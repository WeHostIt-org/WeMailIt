# Development

## Requirements

- Rust, through rustup. `rust-toolchain.toml` pins the exact version, for CI and the
  Docker build too, and rustup installs it with `rustfmt` and `clippy` automatically. A
  new Rust release changes nothing until that version is raised, in a change of its own.
- Node.js 24 and pnpm 10 (`corepack enable` picks the version from `web/package.json`).
- Desktop app only:
  - Windows: Microsoft Edge WebView2 (preinstalled on Windows 10/11).
  - Linux: WebKitGTK 4.1 and friends. On Debian/Ubuntu:
    `sudo apt install libwebkit2gtk-4.1-dev libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev build-essential`
- Docker, only to build the container image.

## Repository Layout

| Path                         | What it is                                                   |
| ---------------------------- | ------------------------------------------------------------ |
| `Cargo.toml`                 | Cargo workspace: shared dependency versions and lints        |
| `crates/wemailit-core`       | Engine library                                               |
| `crates/wemailit-server`     | HTTP server binary (axum)                                    |
| `apps/desktop/src-tauri`     | Tauri 2 desktop shell                                        |
| `web/`                       | React UI (Vite, TypeScript strict, ESLint, Prettier, Vitest) |
| `api/openapi.json`           | Generated API contract (do not edit by hand)                 |
| `scripts/`                   | Helper scripts                                               |
| `Dockerfile`, `compose.yaml` | Web client container                                         |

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

| Variable                                                            | Default          | Meaning                                                                      |
| ------------------------------------------------------------------- | ---------------- | ---------------------------------------------------------------------------- |
| `WEMAILIT_BIND`                                                     | `127.0.0.1:8080` | Listen address                                                               |
| `WEMAILIT_WEB_DIR`                                                  | `web/dist`       | Built web UI directory (relative to the working directory)                   |
| `WEMAILIT_DATA_DIR`                                                 | `data`           | Server database and generated master key (relative to the working directory) |
| `WEMAILIT_SECRET_KEY[_FILE]`, `WEMAILIT_SECRET_KEY_PREVIOUS[_FILE]` | unset            | Master key and older keys; see [Sign-In](sign-in.md#the-master-key)          |
| `WEMAILIT_PUBLIC_URL`                                               | unset            | Public origin for the cross-site check                                       |
| `WEMAILIT_TRUSTED_PROXIES`                                          | unset            | Proxies whose `X-Forwarded-For` is believed                                  |
| `WEMAILIT_INSECURE_DEV_COOKIES`                                     | `false`          | Local development over plain HTTP: cookies without `Secure`, no HSTS         |
| `WEMAILIT_LOG`                                                      | `info`           | Log filter (`tracing` `EnvFilter` syntax)                                    |
| `WEMAILIT_LOG_FORMAT`                                               | `text`           | `text` or `json`                                                             |

Other server flags: `--print-openapi`, `--healthcheck`, `--version`, `--help`.

On first start the server creates `data/` with a `.gitignore` that ignores everything
in it, generates `data/secret.key`, and prints a setup code to the log (see
[First-Time Setup](first-time-setup.md)). To start from scratch, stop the server and
delete `data/`. Chrome and Firefox accept the `Secure` session cookies on
`http://localhost` and `http://127.0.0.1`; for any other plain-HTTP host name, or
Safari, set `WEMAILIT_INSECURE_DEV_COOKIES=true`. The Vite dev server's proxy keeps the
`Host` header, so the cross-site check passes on `http://localhost:5173`.

## Web Server: Setup, Sign-In and Settings

`crates/wemailit-server` holds the server's own state (separate from the mail engine's
store): first-time setup, users, sessions, sign-in settings and the audit log. User
documentation: [First-Time Setup](first-time-setup.md) and [Sign-In](sign-in.md).

| Module                 | What it does                                                                                                                                                                                                                                                                                                                                                                                                                    |
| ---------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `config.rs`            | Environment variables → `Config` (the master key is read by `crypto.rs`, never stored in `Config`); refuses an `https://` public URL without trusted proxies                                                                                                                                                                                                                                                                    |
| `lib.rs`               | `AppState` (opens the data directory and database, re-encrypts secrets after a key change, issues the setup code, notices untrusted proxies) and `app()` (router, classification check, request timeout, security headers, tracing)                                                                                                                                                                                             |
| `serve.rs`             | Accepting connections: header read timeout, write timeout (`WriteTimeout`), connection cap, graceful shutdown (`axum::serve` sets no header timeout, so it is not used)                                                                                                                                                                                                                                                         |
| `api/mod.rs`           | Route table: every route is registered with an access class (`Public`, `SetupSession`, `PendingSignIn`, `SignedIn`, `Administrator`, `Mail`), wrapped in the matching guard and marked as classified; `require_classified` refuses anything else under `/api/v1`; the same-origin check; the OpenAPI document                                                                                                                   |
| `api/setup.rs`         | `/setup/*`: status, setup code → setup session (pause after a replacement), Detect Settings for Mailcow (see [Detect Settings](#detect-settings-mailcow)), Look Up from an email address (see [Account Setup From An Email Address](#account-setup-from-an-email-address)), the not-yet-available SSO test endpoint, `complete`                                                                                                 |
| `api/auth.rs`          | `/auth/*`: methods, login (dispatches `method: mailbox_login`), recovery, session, logout, password change; the sign-in throttle order; session cookies and the session guard                                                                                                                                                                                                                                                   |
| `api/mailbox_login.rs` | Mailbox Login: order of checks, uniform failure, precedence with Local Accounts, auto-adding the mailbox, the password-change rule (module docs)                                                                                                                                                                                                                                                                                |
| `api/oidc.rs`          | Single sign-on routes outside `/api/v1`: `GET /auth/oidc/{slug}/start` and `/callback` (both `Public`, in their own classified table `api::sso_routes`, throttled per address), the flow cookie, the order of checks, the linking rule, uniform refusals to `/?sso=failed` (module docs)                                                                                                                                        |
| `oidc/`                | The single sign-on client: `http.rs` (HTTPS over hyper and rustls with the platform verifier, every address vetted with the engine's `ConnectPolicy` including the one connected to, no redirects, 10 s, 256 KiB, 8 at once), `jwt.rs` (ID token checks with `ring`: RS*, PS256, ES256/384; never `none` or HMAC), `mod.rs` (discovery, key cache with rate-limited refresh, the in-memory single-use flows, the token request) |
| `api/two_step.rs`      | The pending sign-in between the password and the session: the `PendingSignIn` guard and cookie, `/auth/two-step/*` (code, recovery code, required set-up, recovery codes, finish, cancel), the per-account code lock, trusted browsers, deferred "add the mailbox automatically" (module docs)                                                                                                                                  |
| `api/account.rs`       | `/account/*`: Account Security, "Confirm It Is You" (the proof stored on the session row), setting up / replacing / turning off two-step verification, new recovery codes, trusted browsers and sessions                                                                                                                                                                                                                        |
| `two_step.rs`          | TOTP (RFC 6238, SHA-1, 6 digits, 30 s, ±1 step, replay guard), base32 and `otpauth:` URIs, recovery codes (keyed HMAC), the policy decision (`plan`), browser labels, the `reset-two-step` command                                                                                                                                                                                                                              |
| `api/mail.rs`          | `/mail/*`: the `Mail` guard and `MailAccess`, the mail views, sync (one at a time, rate limited), search (`POST /mail/search`, see below), the `MailError` → status table, deleting a stored password the mail server refused (by version), `MailScope` (which accounts a session sees)                                                                                                                                         |
| `api/send.rs`          | Sending (`POST /mail/accounts/{accountId}/send`), the draft limits (`GET /mail/limits`) and Sent-copy outcomes (`GET /mail/accounts/{accountId}/sent-copies/{idempotencyKey}`): the route's own body limit and deadline, validation, rate limits, one send per person, the Sent-copy registry (module docs)                                                                                                                     |
| `api/mail_actions.rs`  | Mail actions (`POST /mail/folders/{folderId}/flags` and `/move`): request types, the folder checked before the body, limits (`ACTIONS_PER_PERSON`, `ACTIONS_SERVER_WIDE`, `Policies::mail_action`), the error mapping (module docs)                                                                                                                                                                                             |
| `background.rs`        | Background sync on the server: who takes part (recently active sessions), `ServerHost`, `BackgroundOptions` (module docs; **Background sync** below)                                                                                                                                                                                                                                                                            |
| `mail.rs`              | The engine inside the server: its PostgreSQL schema (`check_mail_schema`), `MailSecrets` (the engine's `SecretStore` over the server's database), owner ids, the connect policy from the admin settings, `MailOptions`                                                                                                                                                                                                          |
| `api/admin.rs`         | `/admin/*`: general settings, sign-in methods (secret re-send rules, ending sessions of methods turned off), mail server, two-step settings and resets, audit log                                                                                                                                                                                                                                                               |
| `api/sso_admin.rs`     | `/admin/single-sign-on/*`: the Single Sign-On page (providers without secrets, people, added people), re-link, Change Provider and its dry run (`check`), Test Connection, Remove Provider, Remove Link, Add Person and Cancel; the order of checks and the audit entries (module docs)                                                                                                                                                          |
| `api/mailcow.rs`       | `/admin/mailcow/*` and the public `/mailbox-password/check` and `/set`: Mailcow control (see [Mailcow Control](#mailcow-control)); who may do what, the change gate `require_change`, the audit entries, the one secret shown (module docs)                                                                                                                                                                                     |
| `mailcow/`             | The Mailcow API client: `http.rs` (the vetted HTTPS transport), `client.rs` (fixed `get`/`add`/`edit` routes, **no delete**, writes decided by content), `guard.rs` (refused keys), `store.rs` (connection, confirmations, reset links), `people.rs` (what People calls, with a fake)                                                                                                                                           |
| `api/extract.rs`       | `ApiJson` and `parse_json` (JSON-only bodies, errors name the field but never echo values), client IP, strict cookie parsing, `Set-Cookie` building                                                                                                                                                                                                                                                                             |
| `api/error.rs`         | `ApiError` body and error codes; internal errors are logged and answered with a generic message                                                                                                                                                                                                                                                                                                                                 |
| `settings.rs`          | Request types and server-side validation for every setting (host names normalised, numeric-looking names refused); `SecretString` (write-only, redacted `Debug`)                                                                                                                                                                                                                                                                |
| `store.rs`             | PostgreSQL (schema `server`, see [Server Store On PostgreSQL](#server-store-on-postgresql)): the connection, the write lock, migrations, all SQL (including `mail_secrets`), audit log limits and coalescing                                                                                                                                                                                                                    |
| `store_pg_schema.rs`   | The PostgreSQL schema: the baseline (tables, then indexes and triggers) and the list of migrations                                                                                                                                                                                                                                                                                                                              |
| `legacy_sqlite.rs`     | The old SQLite `server.db` migrations, kept for the import of an old data directory and its tests                                                                                                                                                                                                                                                                                                                               |
| `import/mod.rs`        | The generic parts of carrying an old SQLite file over into PostgreSQL (file copy, checks, row copy, sequences, verification, the import record, the rename); see [Importing An Old server.db](#importing-an-old-serverdb)                                                                                                                                                                                                       |
| `import/server.rs`     | The import of an old `server.db` at start: the table list, the order of steps, the start-up reminder                                                                                                                                                                                                                                                                                                                            |
| `import/mail.rs`       | The import of an old `mail.db` (the engine's SQLite store) at start, with the table list from `wemailit_core::mail_import`; see [Importing An Old mail.db](#importing-an-old-maildb)                                                                                                                                                                                                                                            |
| `crypto.rs`            | Master key ring, HKDF subkeys, AES-256-GCM for stored secrets, tokens, CSRF tokens, setup code hash                                                                                                                                                                                                                                                                                                                             |
| `password.rs`          | Password rules and Argon2id hashing on the blocking pool, in three lanes (sign-in, recovery, signed-in work) with bounded queues                                                                                                                                                                                                                                                                                                |
| `throttle.rs`          | In-memory limits: per-address windows (IPv6 per /64 and /48), per-(account, address) locks, per-account budgets, the server-wide ceiling, remembered addresses; bounded tables with expiry sweeps                                                                                                                                                                                                                               |
| `net.rs`               | Trusted proxies, the client address, untrusted-proxy detection                                                                                                                                                                                                                                                                                                                                                                  |
| `headers.rs`           | Security headers (CSP, HSTS, `nosniff`, frame and referrer policies)                                                                                                                                                                                                                                                                                                                                                            |
| `setup_code.rs`        | Setup code generation, normalisation and the log sink                                                                                                                                                                                                                                                                                                                                                                           |
| `clock.rs`             | Wall clock, replaceable in tests                                                                                                                                                                                                                                                                                                                                                                                                |

Security rules for this code, which reviews should check:

- **Every route has an access class.** Routes are added only through `Routes::add`,
  which wraps the handler in the guard for its class. `tests/routes.rs` fails if the
  public routes differ from its reviewed list, if a route is missing from the OpenAPI
  document, if a non-public route answers an anonymous request, or if an administrator
  route answers a non-administrator with anything but `403`. Responses from the route
  table carry a marker; `app()` turns any `/api/v1` (or `/auth/oidc/`) response without it into a `500`,
  so a route mounted outside the table cannot serve anything (also tested over the
  fully built app).
- **Secrets are write-only.** Passwords, SSO client secrets and the Mailcow API key
  are `SecretString`s: deserialised, never serialised, redacted in `Debug`. Responses
  say only whether a secret is set. Stored secrets are AES-256-GCM encrypted with the
  slot name as associated data. `tests/security.rs` searches every response and the
  database files for the test secrets; `tests/logs.rs` does the same for the log.
- **The only secret-like value in the log is the setup code**, deliberately. Request
  bodies are never logged.
- **Tokens are stored hashed** (SHA-256 of 256 random bits). CSRF tokens are derived
  (HMAC of the session token), not stored.
- **Unsafe requests are checked three ways**: `Sec-Fetch-Site`/`Origin` must be
  same-origin, the session's `X-CSRF-Token` must match, and bodies must be
  `application/json` (which a plain HTML form cannot send).
- **Sign-in failures are uniform**: same status, body and Argon2 work for unknown
  users, wrong passwords, disabled users and (for recovery) non-administrators.
- **Anonymous requests cannot lock real people out.** Locks are per (account, client
  address); per-account limits are budgets that only apply to addresses that never
  signed in to the account. Password changes are throttled per person, never by
  anonymous failures. Throttle state lives in `throttle.rs`, with numbers in
  `Policies`, documented in [Sign-In](sign-in.md#wrong-passwords-and-lockouts).
- **Argon2 work is bounded.** Every hash goes through a `password::Lane` with its own
  permits and bounded queue; a full queue answers `429` with `Retry-After` at once.
  Use `Lane::Login`/`Lane::Recovery` only for anonymous sign-in, `Lane::Authenticated`
  for everything behind a session or setup session.
- **Anonymous audit events** go through `audit_anonymous`: fixed actor `anonymous`,
  cleaned and shortened `details.target`, repeats merged. The audit table is pruned on
  every write.
- **A pending sign-in is not a session.** It lives in its own table and cookie
  (`__Host-wemailit_pending`, CSRF purpose `pending`); only `PendingSignIn` routes
  accept it, and `tests/two_step.rs` checks every other route answers it like no
  cookie. The session is created only after the second step, with a new token, and
  Mailbox Login stores nothing (person aside) before it.
- **Two-step secrets and codes are never stored or logged in the clear.** Authenticator
  secrets are sealed with the slot `two_step/totp/user:<id>` as associated data;
  recovery codes are stored as HMAC-SHA256 under a server key sealed in
  `encrypted_secrets`; trusted-browser tokens as SHA-256. Code checks count against the
  per-account lock **before** the check (`reserve_code_attempt`).
- **Sensitive changes need a fresh proof** (`account::require_proof`): the time is
  stored on the session row, so it cannot move to another session.
- **Changing where a stored secret is sent** (an SSO issuer, the Mailcow host)
  requires the secret to be sent again.
- **Single sign-on never matches people by email.** `sso_identities` links (provider,
  issuer, client id, subject) to a person; a link is made only when single sign-on
  creates the person, and an address that already exists is refused. Administrators
  are refused unless `allowAdministrators`; the provider's groups are never read.
  Changing an issuer or client id deletes that provider's links and ends all single
  sign-on sessions. The flow record (state, nonce, PKCE verifier) is removed before
  anything from the callback is used. `tests/sso.rs` runs all of this against a local
  fake identity provider (HTTPS on 127.0.0.1 with a test certificate trusted through
  the engine's `TestHooks`, which exist only with the dev-only `test-support`
  feature; the provider is set to `privateNetwork: true` so the real address policy
  lets the loopback issuer through and nothing else). `tests/fixtures/sso_test_rsa_key.pk8`
  is a throwaway RSA key used only to sign test tokens. The same file covers the
  Single Sign-On page routes: Change Provider (secret kept or replaced, field errors,
  a "/"-only issuer edit, the 409 then proof order, the dry run), Remove Provider (the
  only method cannot go), Remove Link and re-link (Re-Linked for 7 days, no reach
  across providers), and Add Person (verified `email` claim exactness, expiry,
  cancellation by every provider change, parallel callbacks, the people limit, no
  recovery sessions).
- **Mail is reached only through `Access::Mail`.** Mail routes are registered with
  `Routes::mail`, whose handlers get no application state (`with_state(())`): their
  only way to the engine is the `MailAccess` extractor, which the guard
  (`api::mail::authorize`) builds from the authenticated session. It holds an
  `OwnerHandle` for `user:<public id>` of that session's user and nothing else, so no
  owner can come from a path, query or body. Recovery sessions get `403`, and so does
  any session that is neither a WeMailIt-password nor a Mailbox Login sign-in (single
  sign-on). A Mailbox Login session's handle is
  `restricted_to_imap(<the IMAP server that checked its password>)` (`MailScope`), so
  it opens, syncs and **sends from** only accounts at that server. This covers every
  `Access::Mail` route, sending included: the send route finds the account, resolves a
  reply or forward link and saves the Sent copy through the same handle, and the
  Sent-copy route answers only for accounts the session sees (the registry itself is
  keyed by person, not session). Administrators have no extra mail access. The engine
  looks every id up within that owner and scope, so another person's id, an account
  of the person the session does not see, a missing id and a malformed id are the same
  `404`. The engine itself is private to `AppState` (`pub(crate)` accessor).
  `MailAccess` gives handlers no state and no user id: the sync choice and status are
  reached through its narrow methods (`sync_choice`, `set_sync_choice`,
  `background_accounts`, `server_sync_interval`, `now`), which use the session's own
  person. `set_sync_choice` answers `403 partial_mail_access` for a Mailbox Login
  session that does not open every account of the person, or opens none (a person
  without accounts); other sessions may always set it. Routes registered with
  `Routes::mail_passive` (only `GET /mail/sync-status`; `tests/routes.rs` holds the
  reviewed list) are passive: the guard checks the session with
  `store::live_session_passive`, which checks exactly what `live_session` does but does
  not refresh `last_seen_at`, so polling neither keeps the session from idling out nor
  keeps the person in background sync (`recent_mail_sessions`). Routes registered with
  `Routes::mail_read` (`RouteInfo::passive_when_asked`: `GET /mail/accounts`,
  `/mail/accounts/{accountId}/folders`, `/mail/folders/{folderId}/conversations`,
  `/mail/conversations/{conversationId}`, for contacts `/mail/address-books`,
  `/mail/accounts/{accountId}/contacts/sync` and `/mail/contacts/{contactId}`, and for
  calendars `/mail/calendars`, `/mail/accounts/{accountId}/calendars/sync`,
  `/mail/calendars/events`, `/mail/calendars/events/{eventId}`,
  `/mail/calendars/events/{eventId}/editor`, `/mail/calendars/deleted` and
  `/mail/calendar-settings`; `GET /mail/calendars/reminders` is always passive
  (`Routes::mail_passive`, the reminder poll);
  `tests/routes.rs` holds that reviewed list too) are passive only for a `GET` carrying
  `X-Passive-Request: 1`; the one `POST` that may be passive is
  `/mail/contacts/senders`, registered with `Routes::mail_lookup` (`Idle::LookupWhenAsked`:
  it changes nothing; CSRF is still checked)
  (`extract::PASSIVE_HEADER`), which the web client sends on the loads it makes by
  itself after a sync by itself (`ReadOptions.byItself`: AppShell's overview,
  MailView's list and the reader's `Thread`, each only when nothing but the
  background reload changed). Every other route and method ignores the header
  (`tests/background_sync.rs` checks both, and that a marked read is still refused
  cross-site or without a session). The status.s `changeMarker` sums per-account
  change counters in the engine (`OwnerHandle::change_marker`, moved by a sync that
  changed stored mail or failed part-way, and when a background sync gave way) on a
  random base drawn once per engine from `ring`'s system random source, so it never
  reveals the start time; a Mailbox Login session.s marker covers only the accounts it
  opens. `nextSyncAt` and `nextTryAt` are answered only when in the future
  (`background::unix_if_future`, rounded up; also in the desktop app): a due time that
  passed while the account waits for another sync of the person is `null`, never
  "now", which would show when other syncs run. The desktop app keeps its choice in
  `sync-settings.json`: read through the opened file, at most 1024 bytes plus one (a
  larger file is not used), and written to a temporary file that is flushed, renamed
  over it and removed again when any step fails; on Unix the folder is flushed after
  the rename.
- **Mail errors** map to fixed client messages, never the engine's or the mail
  server's text:

  | `MailError` code                                          | Status (`code`)                                                                                                                                                                                                                          |
  | --------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
  | `not_found`                                               | `404 not_found`                                                                                                                                                                                                                          |
  | `invalid_input`                                           | `422 validation_failed`                                                                                                                                                                                                                  |
  | `authentication_failed`                                   | `422 mail_authentication_failed` (the stored password is deleted if it is still the version the request started with; Mailbox Login sessions older than the password still stored end; `401` for a Mailbox Login session that was ended) |
  | `too_large`                                               | `413 message_too_large`                                                                                                                                                                                                                  |
  | `busy`                                                    | `429 rate_limited`, `Retry-After: 5`                                                                                                                                                                                                     |
  | `timeout`                                                 | `504 mail_server_timeout`                                                                                                                                                                                                                |
  | `connection_failed`, `server_rejected`, `outcome_unknown` | `502 mail_server_unavailable`                                                                                                                                                                                                            |
  | anything else                                             | `500 internal` (logged)                                                                                                                                                                                                                  |

  A second Sync of the same account while the person's first runs is `409
sync_in_progress`; a Sync of another account or of a folder waits for it (presses
  take turns), so `202` if that takes long. At most `MAX_WAITING_PRESSES` (3) presses
  wait per person, each at most `QUEUE_WAIT` (25 minutes) behind other presses; past
  either it is `409`. The only other `409`s: a background sync
  that did not give way within `GIVE_WAY_WAIT`, or `MAX_JOINS` joined background syncs
  in a row that ended without a result (neither happens in practice).
  Background sync never otherwise makes a Sync answer `409`: a Sync of an account that is syncing
  in the background joins it, and one of another account or of a folder makes it give
  way (see below). A sync not finished in 20 seconds answers `202` with
  `status: running` and continues.

  **Background sync** (`background.rs`, `WEMAILIT_BACKGROUND_SYNC_MINUTES`, default 5,
  `0` off, at most 1440) runs the engine's scheduler (see
  [Background Sync Scheduler](#background-sync-scheduler)) with `ServerHost`.
  `main.rs` starts it with `AppState::start_background_sync` and stops it after `serve`
  returns, so no sync outlives the server. Candidates are the accounts of people with
  a live standard session (`local_accounts` or `mailbox_login`; recovery and SSO
  sessions never) whose `last_seen_at` is within `ACTIVE_WINDOW_SECONDS` (30 minutes;
  `store::recent_mail_sessions`), or that have a mail window in view: `sync_status`
  notes the session in `AppState::open_windows` (`background::OpenWindows`, in memory,
  by token hash, `OPEN_WINDOW_SECONDS` 3 minutes) without touching `last_seen_at`, and a
  window that was not open before makes the loop read its candidates at once. A first
  sync is spread over `FIRST_SYNC_SPREAD` (10 seconds). Candidates are limited to what
  those sessions' `MailScope` opens,
  with the stored password's version as the credential token (no stored password: not
  ready); a database error while listing the active people is `CandidatesUnavailable`
  (the schedule is kept as it was), while one person whose stored passwords or
  accounts cannot be read is skipped with an error log carrying a code, keeping the
  candidates listed for them last time (`merge_candidates`), so their schedule entries
  stay as they were. `main.rs` goes through `AppState::start_configured_background_sync`
  (`0` minutes: no loop). A sync checks the person is still active and the
  password still stored, builds a `MailAccess` as the `Mail` guard does
  (`MailAccess::new`), takes the person's slot in `AppState::sync_slots` (a
  `wemailit_core::background::SyncSlots<String>`, the group is the owner) without the
  Sync rate limit (`begin_background_sync`; taken: `Busy`), and runs
  `sync_account_in_background` inside `BackgroundSlot::until_give_way`, raced against
  `ServerHost::until_not_allowed` (every `AUTH_RECHECK`, 15 s: the person still has an
  active session that reaches the account and the stored password is still the
  version it started with). Ended either way, it counts as `Busy` and is checked from
  the start at the next try. A refused sign-in (except no stored password) deletes
  nothing and ends no session: `MailAccess::background_password_refused` writes
  `mail.background_password_refused` (actor `background-sync`, no actor id or client
  address, the person's address as `details.target`, merged per target and account by
  `audit_coalesced_for_account`), and the scheduler parks the account. Sign-out, and
  Mailbox Login storing a new password (`add_mailbox`), call
  `AppState::stop_background_sync_of` (`SyncSlots::stop_background`) for an immediate
  stop; a session revoked otherwise,
  a person disabled (a database trigger) or the Mail Server's trust withdrawn is seen
  by the 15-second check, so that is how long a background sync can run on an
  authorization that has ended (there is no single place all of those pass through).
  A Sync the person presses goes through `MailAccess::sync_pressed` (rate limit, then
  `SyncSlots::sync_pressed`): an account Sync first checks its own session sees the
  account (`list_folders`), then joins a background sync of that account or runs; a
  background sync of anything else is asked to give way and the slot waited for (at
  most `GIVE_WAY_WAIT`, 10 s); another pressed Sync is waited for (per-group `Notify`,
  at most `MAX_WAITING_PRESSES` waiting, `QUEUE_WAIT` each). Once it has the slot, or
  a joined result, `sync_in_slot` checks the session again (`still_authorized`,
  `store::session_opens_mail`: standard, unexpired, not idle, person enabled, still
  the same sign-in method and checking Mail Server); if not, `401` and nothing runs.
  Whether it ran or joined, its result is handled by the Sync route's own code: an
  `authentication_failed` goes through `password_rejected` (in one transaction:
  deleting the version this request read; if that deleted nothing while a password is
  still stored, the refusal is stale: nothing else happens, `mail.password_refusal_stale`
  with `details.background`, answer `502 mail_server_unavailable` to try again;
  otherwise ending Mailbox Login sessions created up to the request's start second,
  `mail.password_rejected`; never for `NoSavedPassword`), and a success is reported to the schedule
  (`AppState::report_manual_sync`). A joined result is a `SharedSyncResult` carrying
  the password version the background sync started with: its refusal goes through
  `joined_password_rejected` for that version (audited with `"background": true`), or,
  when a newer password is stored now (`JoinedRefusal::Stale`), deletes nothing and
  the Sync runs once more itself (`sync_in_slot`, not taken from the rate limit); a
  second stale joined refusal goes to `stale_refusal` (audited as stale, `502`). A
  joined background sync that gave way or was stopped lets the Sync press again (at
  most `MAX_JOINS` joins, then `409`). `start_background_sync` refuses a second start while one runs.
  At most `max_connections / 4` background syncs in all. Results stay visible through
  `lastSyncedAt` and the account state; nothing was added to the API. Tests:
  `tests/background_sync.rs`: new mail without Sync on a one-second interval; with a
  one-hour interval and the first sync at once, an account Sync joining a held
  background sync (released only once `AppState::joined_background_syncs` shows the
  join; `200`, no login of its own) and a folder Sync making it give way (`200`); a
  plain `NO` and then a changed password parking it (nothing deleted, no session
  ended, the audit row, not offered again), a pressed Sync bringing it back, a
  pressed Sync deleting the refused password as always, a new Mailbox Login resuming
  it; sign-out and a deleted session ending a held background sync; the 30-minute
  rule on the manual clock, an account without a stored password (not ready, skipped
  without a login); `0` off, a second start refused, stopping and starting again; a
  pressed Sync's refusal of the old password answered after a Mailbox Login (the clock
  advanced while it was checked) stored a new one (`502`, new session and password
  kept, `mail.password_refusal_stale`); a waiting Sync whose session was deleted
  answering `401` without a login.

  **Search** (`POST /mail/search`, JSON body `SearchRequest { q, accountId?,
folderId?, offset?, limit? }`, unknown fields refused, CSRF token required like
  every session POST; it changes nothing and is a POST only so the words stay out of
  the URL) searches the
  engine's index of the person's stored mail through the same `MailAccess` handle, so
  ownership, `MailScope` and withdrawn trust behave as for the lists (a
  WeMailIt-password session keeps finding the stored mail of an account whose trust
  was withdrawn; nothing contacts a mail server). It maps errors itself:

  | Case                                                                         | Status (`code`)                                                                                                   |
  | ---------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------- |
  | `q` missing or blank                                                         | `422 validation_failed`, field `q`, code `required`                                                               |
  | `q` over `max_search_chars` / `max_search_words` (engine `invalid_input`)    | `422 validation_failed`, field `q`, code `too_long`                                                               |
  | the search ran past `search_timeout` (engine `timeout`)                      | `422 validation_failed`, field `q`, code `too_broad` (not `504`: no mail server is involved, and more words help) |
  | body not JSON, an unknown field, or a field of the wrong type (`offset: -1`) | `400 invalid_body` (names the field, never echoes a value)                                                        |
  | not `application/json`                                                       | `415 unsupported_media_type`                                                                                      |
  | `limit` outside 1 to `max_search_results`                                    | `422 validation_failed`, field `limit`                                                                            |
  | malformed, missing or another person's `accountId` / `folderId`              | `404 not_found` (identical)                                                                                       |
  | more than 120 searches a minute (`Policies::mail_search`)                    | `429 rate_limited`                                                                                                |
  | `SEARCHES_PER_PERSON` (2) searches of the person running                     | `429 mail_busy` ("Other searches of yours…")                                                                      |
  | `SEARCHES_SERVER_WIDE` (2) searches running on the whole server              | `429 mail_busy` ("The server is running many searches…")                                                          |

  The per-person count and the server-wide permit (`AppState::search_permits`) are
  taken in the handler and moved into the engine's store work
  (`SearchControl::hold`), so they count until the SQLite query has ended, not until
  the response future ends; at most 2 of the store's 4 read connections are ever
  searching. If the request is dropped (the client went away, or the request
  deadline), `CancelOnDrop` sets the query's cancel flag and the store's progress
  handler stops the query at its next check (`SEARCH_CANCELLED`).

  **Search filters and paging** (design/mockups/search.html D7, D17). `SearchRequest`
  also takes `includeJunkAndTrash`, `from`, `sentTo`, `subject` (each at most
  `max_search_chars`), `after` / `before` (Unix seconds, the message's date; `before`
  exclusive), `hasAttachment`, `unread`, `flagged`, `keywords` (tag keywords, at most
  `SEARCH_MAX_KEYWORDS`), `folderIds` (at most `SEARCH_MAX_FILTER_FOLDERS`, each the
  person's or the whole request is `404`) and `sort` (`newest` / `oldest`). `q` may be
  absent when a filter is set. The filters are conditions in the store's query
  (`store/mod.rs` `search_hits`, bound parameters, never text built into SQL), applied
  before the page is cut, so `total` counts every match. `offset` at or past
  `SEARCH_MAX_RESULTS` (1,000) is `422` field `offset` code `too_far`; too many keywords
  or folders is `too_many`; an `after` past `before` is `after` `invalid`; a filter
  over the length limit is that field's `too_long`. Each item gains `matchedMessages`
  and `folderCount`; the page gains `accounts` (per searched account: folders, folders
  never synced, the oldest and newest last sync of the searched folders, and the last
  sync outcome `connected` / `password_needed` / `cannot_connect`) for the screen's
  notes (D19, D20).

  **Search On The Mail Server** (`api/mail_search.rs`, `POST /mail/search/server`, body
  `ServerSearchRequest { accountId, folderId?, includeJunkAndTrash?, q?, from?, sentTo?,
subject?, since?, before?, unread?, flagged?, limit? }`, days as `YYYY-MM-DD`). Only
  when the person presses the button, one account per request (D22). Checks in order:
  the person's `Policies::mail_server_search` window (20 per 10 minutes, before the
  body is read; `429 rate_limited`), the account and folder are the person's (else the
  same `404`), the days are real days (`422` `since` / `before` `invalid`), `limit` 1 to
  `SERVER_SEARCH_MAX_RESULTS` (100), at least one word or filter (`q` `required`). The
  engine (`engine/server_search.rs`) runs one at a time per person, at most 25 folders,
  20 s each and 60 s in all; the text reaches the mail server only as IMAP quoted
  strings or literals (`imap/search.rs`), never as IMAP syntax; text the server refuses
  (`BADCHARSET`, letters it cannot search) marks every folder `not_supported`, and the
  screen says so.
  The answer lists the hits (each with its folder's `uidvalidity` and its `uid`; stored
  ones carry `messageId` / `conversationId`), how many matched, whether more matched,
  and each folder's outcome. Nothing is stored and the words are never logged.
  Attachment and tag filters are not offered there (D23).

  **Opening a hit that is not downloaded** (`POST /mail/search/server/open`, body
  `OpenServerHitRequest { folderId, uidvalidity, uid }`, answer `OpenedServerHitView {
messageId, conversationId }`; desktop `mail_search_server_open`): counted against
  `Policies::mail_action`; the folder must be the person's (else the same `404`, before
  any connection); a `uidvalidity` that is not the stored one is refused (`refused`,
  "search again after the next sync"); a message stored already is answered without a
  connection. Otherwise the engine (`Scope::open_server_hit`) EXAMINEs the folder
  (read-only), fetches that one UID with `BODY.PEEK` (no `\Seen` set) within
  `SERVER_SEARCH_FOLDER_TIME`, and stores it as a sync would (the account's message cap
  applies; the next sync finds it stored). A UID gone from the server is `refused`.

  **How much of an account is listed** (D20): each sync records the folder's `EXISTS`
  count from SELECT in `folders.server_messages` (migration 34 / 13). The search page's
  `accounts[]` carry `storedMessages` (messages stored in the searched folders) and
  `serverMessages` (their sum, `null` until a sync has recorded it); the screen says "N of
  about M messages listed" while they differ.

  **Saved searches** (`api/mail_search.rs`; engine `engine/saved_searches.rs`, store
  `store/saved_searches.rs`, SQLite migration 35 / PostgreSQL 14 `saved_searches`):
  `GET /mail/saved-searches` (`items` listed by name, `removed` the latest removal
  first, `max` 20), `POST /mail/saved-searches` (`{ name, query }`), `PUT
/mail/saved-searches/{savedSearchId}` (`{ name?, query? }`), `POST
.../{savedSearchId}/remove` and `.../restore`. Every statement has `owner = ?`; ids of
  another person are `404`. A name is 1 to 60 characters; a query is words, scope and
  filters only (at most 4 KiB as JSON, its folders at most `SEARCH_MAX_FILTER_FOLDERS`
  and each the person's), never results or counts. At most 20 listed (`name`
  `too_many`) and 100 rows with the removed ones (`name` `too_many_kept`). Removing sets
  `removed_at`; restore clears it at any time. **A removed row is never deleted**: the
  mockup states no rule for a permanent delete. Changes count against
  `Policies::mail_action`.

  **Attachment file names** (D29; SQLite migration 34 / PostgreSQL 13):
  `messages.attachment_names` holds the parts' file names, one per line, from
  `BODYSTRUCTURE` at sync or from the parsed message once opened (never the files'
  contents). The search source adds them to the `body` column. Rows stored before have
  none: each sync then fills up to `sync::ATTACHMENT_NAMES_PER_SYNC` (200) of a folder's
  messages marked with attachments (newest first, `UID FETCH … (UID BODYSTRUCTURE)` only)
  and indexes them again; opening a message fills its names too.

  **Mail actions** (`api/mail_actions.rs`): `POST /mail/folders/{folderId}/flags`
  (`FlagsRequest { messageIds?, conversationIds?, seen?, flagged? }`) and `POST
/mail/folders/{folderId}/move` (`MoveRequest { messageIds?, conversationIds?, target?:
inbox|archive|trash|junk, targetFolderId? }`, exactly one of the two targets). Both
  `Access::Mail`, CSRF like every session POST, `deny_unknown_fields`. The folder is
  looked up within the handle **before the body is looked at** (like the send route),
  so a caller without the folder always gets the same `404`. A conversation stands for
  its messages in the path's folder only. The answer is `ActionReportView { folderId,
targetFolderId?, done, failed, unknown, results: [{ messageId, outcome: done|gone|
failed|copied_not_removed|copied_marked_deleted|unknown, movedToMessageId?, wasSeen?,
wasFlagged? }] }` (`wasSeen`/`wasFlagged` are a flag change's earlier state per message,
  for Undo, read from the mail server with `UID FETCH (FLAGS)` in the same session right
  before the `UID STORE`, never from the local copy; left out for moves, for a message the
  server sent no flags for, and by older servers, so clients treat them as optional and
  Undo leaves such a message alone);
  `failed` counts `failed`, `copied_not_removed` and `copied_marked_deleted`, `unknown`
  the moves cut off part-way, and `gone` (moved or deleted elsewhere meanwhile) counts
  in none. Every request is counted against the rate limit first, before the folder or
  the body is looked at, so probing ids costs from the same budget. There is no route
  that deletes permanently, and
  "Not Junk" is a move from Junk with `target: inbox`. The engine's per-operation
  rules are in [Mail Actions](#mail-actions).

  | Case                                                                                                                                                                                           | Status (`code`)                                                                           |
  | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------- |
  | malformed, missing or another person's folder, message or conversation (also a message of the person in another folder)                                                                        | `404 not_found` (identical)                                                               |
  | body not JSON, an unknown field, a wrong type, an unknown `target`                                                                                                                             | `400 invalid_body`                                                                        |
  | not `application/json`                                                                                                                                                                         | `415 unsupported_media_type`                                                              |
  | no ids, more than 1000 ids in a list, more than `maxActionMessages` (`GET /mail/limits`) before or after conversations are expanded                                                            | `422 validation_failed`, field `messageIds` (`required` / `too_many` / `invalid`)         |
  | flags without `seen` or `flagged`                                                                                                                                                              | `422 validation_failed`, field `seen`                                                     |
  | no target or both, no Archive folder, a target in another account, a virtual or non-selectable target, the same folder (Trash to Trash: "WeMailIt does not delete mail permanently.")          | `422 validation_failed`, field `target` (`required` / `invalid`; the engine's fixed text) |
  | the mail server refused: read-only folder, `NOPERM`, `CANNOT`, `TRYCREATE`, `NONEXISTENT`, or a server with neither `MOVE` nor `UIDPLUS`                                                       | `422 mail_action_refused` (fixed engine text, never the server's)                         |
  | stored password rejected                                                                                                                                                                       | as for the other mail routes (`mail_authentication_failed`, the password is deleted)      |
  | more than 120 action requests a minute (`Policies::mail_action`; counted before any other check, so also refused ones)                                                                         | `429 rate_limited`                                                                        |
  | `ACTIONS_PER_PERSON` (2) actions of the person running, or `ACTIONS_SERVER_WIDE` (24) on the server (`AppState::action_permits`), or the account's sync still running after `action_lock_wait` | `429 mail_busy`                                                                           |

  Logs and the audit log never name a message, subject or folder. `tests/mail_actions.rs`
  covers the contract (flags, Trash and back without a duplicate after sync, no Archive
  folder, validation before any IMAP command, `NOPERM`, the rate limit); the routes are
  pinned in `tests/routes.rs` and swept by `tests/mail.rs` (foreign ids) and
  `tests/mail_security.rs` (every non-mail session refused; a re-pointed mail server
  receives no `STORE`/`MOVE`/`COPY`/`EXPUNGE`).

  The words are never logged or audited by WeMailIt: they are in the body, the
  request span (`lib.rs`, `TraceLayer`) records the method and path only, body errors
  name the field but never its value, and the handler logs nothing about `q`. Because
  they are not in the URL, a reverse proxy's access log and browser history do not
  see them either; a proxy configured to log request bodies would. Responses carry
  `Cache-Control: no-store` like every `/api/` response (`headers.rs`).

  Sending maps some codes differently, because the client must know whether the
  message went out:

  | Send outcome                                                                                                                                           | Status (`code`)                                                                                                                                     |
  | ------------------------------------------------------------------------------------------------------------------------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------- |
  | sent to at least one recipient (or a repeat of such a send)                                                                                            | `200`, `rejected` lists refused recipients, `replayed` marks a repeat                                                                               |
  | `server_rejected` with every recipient refused                                                                                                         | `422 recipients_refused`, one `fields` entry per recipient: `to[i]`/`cc[i]`/`bcc[i]`, `code` = SMTP code, `message` = the server's sanitised reason |
  | `outcome_unknown`                                                                                                                                      | `502 send_outcome_unknown` (may have been sent; a repeat with the key answers the same and never sends)                                             |
  | `busy`, or another send of the person running, or all send permits taken                                                                               | `429 mail_busy`, `Retry-After: 5` (safe to retry with the same key)                                                                                 |
  | `too_large` (the mail server's `SIZE`), or the draft over the limits                                                                                   | `413 message_too_large` (`fields`: `attachments[i]` or `message`, code `too_large`, for the server's own check)                                     |
  | body over `maxRequestBytes`                                                                                                                            | `413 payload_too_large`                                                                                                                             |
  | `not_found` for the linked message, or a link to another person's / account's / a missing message                                                      | `422 validation_failed`, `link.messageId`, code `not_found` (identical in every case)                                                               |
  | `invalid_input`                                                                                                                                        | `422 validation_failed`, field `message`                                                                                                            |
  | `connection_failed`, other `server_rejected`                                                                                                           | `502 mail_server_unavailable`                                                                                                                       |
  | `authentication_failed` (the outgoing server answered `AUTH` with `535`)                                                                               | `422 send_sign_in_rejected`: the stored password is **not** deleted and no session ends (see below)                                                 |
  | the outgoing server could not check the password (`454`, other `4xx`, `534`, no usable mechanism: the engine's `AuthUnavailable`, a `server_rejected`) | `502 mail_server_unavailable`; nothing deleted, no session ends                                                                                     |
  | no mailbox password stored for the account (deleted after a rejection, or because the administrator changed the server it was checked against)         | `422 mail_authentication_failed`, before the body is read or any server is contacted; nothing is deleted                                            |
  | `timeout`, other `not_found`                                                                                                                           | as above                                                                                                                                            |

  **Why a `535` on send stays a send-only error.** The stored password is the IMAP
  one; sign-in and sync check it and handle its rejection (with the password-version
  guard). Some mail servers require a separate permission or an app password for
  submission, so a `535` from the outgoing server alone does not prove the mailbox
  password is wrong, and deleting it there would sign the person out of mail they can
  still read. The next sync with a really wrong password deletes it the usual way.

- **Mailbox passwords** are written by the engine through `MailSecrets` only (only
  for an existing, active user, only after a successful IMAP login), sealed with the
  row's owner, account and kind as associated data, and deleted per account in one
  statement, by `ON DELETE CASCADE` with the user, by a trigger when the user is
  disabled, when the mail server refuses them (only the version that was used), and
  when the administrator changes the server they were checked against
  (`mail.trust_withdrawn`, which also ends every Mailbox Login session when the
  checking server changes). An account without a stored password still shows its
  cached mail to a WeMailIt-password session but cannot sync or send; a Mailbox Login
  stores the password again only for accounts at the current Mail Server, so an
  account at a replaced mail server stays read-only.
- **No switches that weaken security** other than `WEMAILIT_INSECURE_DEV_COOKIES`.
  There is none for TLS or the connect policy: tests reach the engine's fake IMAP and
  SMTP servers through the `test-support` feature (below).
- Request bodies are limited to 64 KiB; header, request and write timeouts and the
  connection cap are in `serve.rs`. The write timeout (30 s) closes a connection only
  when the client accepts no response data for that long; it never measures how long
  a request or response takes, so the send route's long upload and its wait for the
  mail server are unaffected. Direct exposure without a reverse proxy is unsupported.
- **Sending is the one exception to the body limit, and is bounded instead**
  (`api/send.rs`): the body may be up to `maxRequestBytes` = 2 × the engine's
  `max_draft_size` + 1 MiB (51 MiB by default), refused early on a larger
  `Content-Length`, read with a hard cap and a deadline of 15 s + 1 s per 128 KiB;
  the request may take 10 minutes (`serve::SEND_REQUEST_TIMEOUT`, every other request
  30 s). One send per person at a time and `MailOptions::send_concurrency` (4)
  server-wide, taken before the body is read (`429 mail_busy`), so at most 4 bodies
  are in memory. Per person, 20 messages per 10 minutes and 200 recipients per hour
  (`Policies::mail_send`, `mail_send_recipients`; `429 rate_limited`), checked after
  validation and counted only for a message that went out or whose outcome is
  unknown; a repeat of a key this server already answered is never refused by them.
  The sender is always the account's own address: a `from` in the request must
  equal it (`422 not_allowed` otherwise), and SMTP and the Sent save use only the
  account's stored endpoints; nothing in the request names a host or port. The
  idempotency key is scoped by the engine to the owner and account (there is no
  server-side cache of bare keys; the Sent-copy registry is keyed by owner, account
  and key). Every field is validated
  server-side (address syntax as the engine's, no control characters in headers,
  file names, MIME types, base64, counts and sizes) with `422` field errors that
  never echo values; no response returns the subject, text, HTML or attachments.
- **The Sent copy** is saved by the engine in the background. The send waits up to
  `MailOptions::sent_copy_wait` (5 s) and answers `saved`, `no_sent_folder`, `failed`
  or `pending` (`unknown` for a repeat whose copy was not recorded). Outcomes live in
  memory (`SentCopyRegistry`, keyed by owner, account and idempotency key, 1 hour, at
  most 10 000, oldest dropped) and `GET
/mail/accounts/{accountId}/sent-copies/{idempotencyKey}` returns them; another
  person's, an expired or a forgotten key is the same `404`.

To test:

```sh
cargo test -p wemailit-server
```

The integration tests (`tests/*.rs`, harness in `tests/common/mod.rs`) drive the
router in-process with a manual clock, a temporary data directory and a cookie-keeping
client. The builder can set smaller throttle policies, hashing lanes, audit limits and
trusted proxies. `tests/serve.rs` uses paused Tokio time for the request timeout and a
real loopback socket for the header timeout, the connection cap and a slow, large send
that outlasts small write and header timeouts (the write timeout's own tests are in
`serve.rs`).

**Mail tests.** `tests/mail.rs` (and `tests/mail_logs.rs`, a single test with a global
log subscriber) run Mailbox Login and the mail routes against the engine's fake IMAP
server over real TLS on `127.0.0.1` (`tests/common/mailfake.rs`):

- The fake comes from `wemailit_core::testing::FakeImap`, compiled only with the core
  crate's **`test-support`** feature. The server enables that feature **only in its
  `[dev-dependencies]`**, so `cargo build --release -p wemailit-server` does not
  include it (Cargo's feature resolver 2 keeps dev-dependency features out of normal
  builds; check with `cargo tree -p wemailit-server -e normal,features -i
wemailit-core`). The core crate also refuses to compile the feature without
  `debug_assertions`, so an optimised build with it fails.
- The engine trusts the fake's freshly generated certificate through
  `MailOptions::test_hooks` (empty and inert without the feature). Everything else is
  production code: the administrator sets the Mail Server to `127.0.0.1:<port>`
  through the API, which puts exactly that host and port on the connect policy.
- They cover: another person's ids give the same `404` as missing ids on every mail
  route of the route table; administrators and recovery sessions cannot read others'
  mail; every Mailbox Login failure is the same `401`, a disallowed domain contacts no
  server, and throttles refuse before the fake sees a login; mailbox passwords are
  absent from responses, the log and both database files; ciphertexts moved to another
  row do not open; every deletion path; key rotation; one sync at a time.
- **Sending** (`tests/send.rs`) also uses the engine's fake SMTP server
  (`wemailit_core::testing::FakeSmtp`, same feature, implicit TLS on `127.0.0.1`;
  `mailfake::start_with_smtp` trusts both certificates and points the Mail Server's
  IMAP and SMTP at the two fakes). It covers: a send with Cc, Bcc (in no header), HTML
  and an attachment reaches the fake exactly once, and the same key replays without a
  second transmission; the Sent copy (`saved`, and `pending` then `saved` through the
  sent-copies route, which another person cannot read); partly and wholly refused
  recipients; `send_outcome_unknown` and that its repeat does not contact the server;
  field errors for every field without echoing values; links to another person's,
  missing and malformed message ids give the identical `422`, another person's
  account the same `404` as a missing one; `GET /mail/limits`; a 1 MiB attachment
  passes while other routes keep the 64 KiB limit; request and draft size limits;
  the rate limits (repeats are not refused) and one send at a time per person; an
  SMTP `535` is `send_sign_in_rejected` and `454`, `421` and `534` are
  `mail_server_unavailable`, and neither changes the stored password or the session
  (the fake's `auth_reply` option).
- **Attachment downloads** (`tests/attachments.rs`) cover: the download headers
  (`attachment` with a sanitised `filename` and RFC 5987 `filename*`, always
  `application/octet-stream`, `nosniff`, `no-store`, the sandbox CSP,
  `Cross-Origin-Resource-Policy: same-origin`, no cookies) and that no `STORE` reaches
  the fake (the message stays unread); hostile names and types (`../`, CR/LF, a
  right-to-left override, 400 characters, `text/html`, SVG); another person's message
  and a missing attachment give the same `404` as a missing message; an attachment over
  `WEMAILIT_MAIL_MAX_ATTACHMENT_MB` is `413`; the per-person and server-wide download
  limits are `429 mail_busy` and more than 60 downloads a minute `429 rate_limited`; on
  a real TCP socket, a request pipelined behind a slow download is never answered
  (`Connection: close`) and does not lift the deadline, a slow reader is cut off at the
  deadline (the socket is reset), and the download slot is held until the connection
  has ended (`a_pipelined_request_does_not_lift_the_download_deadline`,
  `a_slow_reader_is_cut_off_at_the_download_deadline`); after trust is withdrawn, a WeMailIt-password session
  still gets a cached message but an uncached one is refused without a connection, and
  the Mailbox Login session has ended (`401`).
- **HTML mail** (`tests/html_mail.rs`) covers: the frame document's headers (its own
  CSP, `X-Frame-Options: SAMEORIGIN`, `nosniff`, `no-store`, `no-referrer`,
  `Cross-Origin-Resource-Policy: same-origin`, `Accept-Ranges: none`, no cookies); a
  hostile message (script, event handlers, `javascript:` link, remote, missing and SVG
  images, `position:fixed` and `url(` in a style) comes out inert with the inline PNG
  embedded and the counts in the body's `html`; `HEAD` is `405`, a `Range` request gets
  the whole document; `Sec-Fetch-Dest` other than `iframe` or `Sec-Fetch-Site` other
  than `same-origin` is `403` before any lookup; no session is the JSON `401`; another
  person's, a missing and malformed ids give the identical `404` document; oversized
  HTML is `too_large` and the frame shows the escaped text with a notice (never the
  raw HTML); a plain-text message has `html: null`; 40 vectors of the shared corpus
  come out of the route exactly as out of the sanitiser; the UI policy has `frame-src
'self'`. The table-driven sweeps in `mail.rs` and `mail_security.rs` cover the route
  for ownership, recovery and single sign-on sessions, and withdrawn trust.
- **Helper start-up in tests.** A debug build of an HTML helper process can take more
  than a second to start while the whole workspace's tests run. Tests whose display
  must finish (`html_mail.rs` through `mailfake::process_worker`, the self-checks in
  `html_worker.rs` and the desktop's `engine_start.rs`, and the answering and failing
  modes of `a_misbehaving_worker_is_mapped_to_an_outcome`) add four times the helper's
  measured start-up to their display budget; the modes that must time out keep the
  short 500 ms budget. Production limits are unchanged.
- **The mail-path security review** (`tests/mail_security.rs`) runs the review's
  attacks against two fake server pairs, the real one and one an administrator
  controls: re-pointing Mailbox Login or the Mail Server opens none of the victim's
  mail and **sends nothing from the victim's account** (every id-taking `Mail` route,
  send and Sent-copy outcomes included, answers the body of a missing id; a reply
  link to the victim's mail is refused like a missing message; nothing reaches the
  victim's outgoing server); a WeMailIt-password session's send from an account
  whose trust was withdrawn is refused without contacting any server; recovery and
  single sign-on sessions get `403` on every `Mail` route; plus guesses, reserved
  throttles, check and people caps and late rejections. Search finds nothing of the
  victim's after either re-point, and the victim's account and folder ids as search
  scope are the `404` of a missing id. `tests/migrations.rs` checks
  that an old SQLite `server.db` from before migrations 4, 5 and 6, and before the
  added-people migration (9), upgrades cleanly (the schema an import starts from);
  `tests/pg_schema.rs` checks the same rules on the PostgreSQL schema.

`tests/routes.rs` also checks that `/mail/` routes are exactly the `Mail` class, that
the mail routes are a reviewed list (reading, searching, sync and sending; nothing
changes stored mail), and that recovery sessions get `403` on all of them. The
cross-owner test in `tests/mail.rs` covers the send and sent-copy routes too (with a
valid body, so the owner's own send succeeds), and search, whose ids are in the body:
another person's `accountId` / `folderId` give the body of a missing or malformed id,
and each person finds only their own copy of the same message.
`search_is_validated_private_and_limited` and `searches_are_rate_limited_per_person`
cover validation, `no-store` and the rate limit; the per-person concurrency count is a
unit test in `api/mail.rs` (a search cannot be held open from outside).
`tests/mail_logs.rs` checks that a distinctive search word reaches neither the log
(TRACE level) nor `audit_log`.

### Passkeys And Security Keys (Server Only)

The server part of `design/mockups/passkeys.html` (D1 to D33, B1, B2) is built;
the web screens are not, so people cannot use passkeys yet.

**Verifier** (`src/webauthn.rs`). A small WebAuthn verifier on `ring`, with no
WebAuthn crate, no OpenSSL and no new crypto crate (D21). It has a strict CBOR
reader of its own. It takes definite lengths only and refuses tags, floats,
duplicate map keys, lengths longer than the bytes left, and trailing bytes.
It has a nesting limit (8) and an item limit (512). It does not insist on
the shortest encoding of a number. It reads COSE keys for ES256 (P-256), EdDSA (Ed25519) and
RS256 (2048 to 4096 bits). Attestation is always `none`: a statement is not
checked. For registration and for signing in it checks, in order:

- the `clientDataJSON` type, challenge (constant time) and exact origin, with
  no `crossOrigin` and no `topOrigin`;
- the relying party id hash;
- user present and user verified (D5);
- the backup flags;
- the credential data (present for registration, absent for signing in);
- the signature over `authenticatorData || SHA-256(clientDataJSON)`.

The relying party is the exact host of `WEMAILIT_PUBLIC_URL` when it is `https`
(`http://localhost` is allowed for development). Otherwise the passkey routes
answer `409 passkeys_unavailable` (D3). The counter rule (D16) is
`check_counter`: 0 and 0 is a key without a counter, and otherwise the new
value must be higher. At a sign-in the backup-eligible flag must equal the one
stored with the key. At registration a key that could never verify is refused
(`check_usable`: a P-256 point off the curve, an RSA modulus under 2048 bits or
even, an exponent below 3 or even). The unit tests build every message by hand
and refuse each check on its own. One RFC 8032 known-answer vector checks the
Ed25519 path against published data. ES256 and RS256 are checked against fixed
bytes captured once from the test authenticator and pinned
(`pinned_es256_and_rs256_assertions_verify`). Those are not the W3C test
vectors, which were not reproduced here; a real browser and key should still
be tried before release.

**Storage** (Postgres migration 6, `PASSKEYS` in `src/store_pg_schema.rs`,
after the tags migration 5; code in `src/store/passkeys.rs`):

- `passkeys` holds one row per key. The `CHECK` constraints tie the key's
  root to its use: a key that signs in has `key_use = sign_in` and
  `root_method = local_accounts`, and a second-step-only key has no root. It
  also stores the relying party id the key was made for (D4).
- Removing a key never deletes the row (D15). It sets `removed_at`,
  `removed_by` and `removed_reason` and keeps the row, so the same
  authenticator cannot be added again. A key whose counter went back is
  `paused` (D16).
- `passkey_people` holds the 32 random bytes of the person's user handle. It
  is never the id or the address.
- `users.two_step_on` is the stored "two-step on" fact (D9). It is backfilled
  from people with an app, and `User::two_step_enabled` reads it OR an app.
- Sessions and pending sign-ins keep the root `method` and gain `first_step`
  (`password`, `passkey`, `mailbox_password`, `single_sign_on`) and
  `passkey_id`. There is no `method = passkey` (D7, D22). The second steps
  `passkey` and `security_key` are added.
- `sessions.password_review_until` marks the one session Change Password
  opened. The password-change review (D28) checks it and clears it in its
  transaction, so only that session may review, once, within 15 minutes. A
  stronger hash written at a password sign-in (`store::rehash_password`) is
  not a change and keeps `changed_at`.
- `two_step_settings` gains the two administrator switches, both on by default
  (D19).

**Challenges** (D23) are kept only in server memory (`api::passkeys::Challenges`),
never in the database. Each one records its purpose, its owner (none, the
pending sign-in, or the session) and the hash of the browser's
`__Host-wemailit_webauthn` cookie. A challenge is taken out before anything is
checked, so it works once. It lives 5 minutes. Sign-in challenges (anyone may
ask) and owned ones (second step, set-up, confirm, adding a key) are counted
apart: for each kind at most 50 wait per address and 10,000 in all, and a
request only ever drops a challenge of its own kind. The cookie is sent again
with a fresh `Max-Age` at every begin. A restart forgets them all; the browser
then asks for a new one (`409 challenge_expired`, which never counts as a
failed sign-in, D17).

**Around the keys.** Removing, replacing or pausing a key, an administrator
removing one, and turning Security Keys As A Second Step off all forget the
person's trusted browsers (every key holder's for the switch), as replacing an
authenticator app does. Starting a registration uses up the proof with a
guarded write, so one proof starts one registration even when requests race.
Finishing re-reads the session, the person and the switches in its
transaction. A key that could be used for nothing is refused while Security
Keys As A Second Step is off: a second-step key, or a first key that would
turn two-step verification on (`addBlocked: unavailable`). A sign-in key may be
added while Sign In With A Passkey is off; `signInAllowed: false` tells the
screens not to call it a way to sign in until it is on again. While two-step
verification is on and no recovery codes exist (a page closed before they were
shown), every key sign-in stops at stage `codes` (`codesReason: none_left`)
until new codes are saved.

**Routes** are in `src/api/passkeys.rs` and pinned in `tests/routes.rs`. None
is reachable with a desktop app's device token (D25). A refused passkey
sign-in is always `401 invalid_credentials`, and a refused key elsewhere is
`422 key_refused`. The reasons go only to the audit log, under
`auth.passkey_refused` and `passkey.refused` (D18). No credential id, public
key or user handle is written to the log or the audit log. Credential ids
reach the browser only in the WebAuthn options, after the person is known.
`Permissions-Policy` allows `publickey-credentials-get` and
`publickey-credentials-create` for our own origin only (D3).

`tests/passkeys.rs` drives everything with a software authenticator (ES256
with `ring` and CBOR written by hand).

### Reset WeMailIt Password

The approved design is `design/mockups/admin-password-reset.html` (D1 to D21);
what people see is in [Resetting Someone's WeMailIt Password](sign-in.md#resetting-someones-wemailit-password).
Routes and their checks are listed at the top of `src/api/password_links.rs`; SQL
is in `src/store/password_links.rs`.

**Storage** (Postgres migration 7, `ADMIN_PASSWORD_LINKS` in
`src/store_pg_schema.rs`, after the passkeys migration 6):

- `account_password_links` holds one row per link: `token_hash` (SHA-256 of the
  32 random bytes, `CHECK` 32 bytes; the token itself is never stored), the
  person, who made it (name or `server command`, and the administrator's id),
  `created_at`/`expires_at` (24 hours), `stopped_password`, `from_recovery`,
  `used_at`/`used_ip`/`used_label`, `notice_seen_at`, and
  `withdrawn_at`/`withdrawn_by`/`withdrawn_reason` (`withdrawn`, `new_link`,
  `blocked`, `password_changed`). `CHECK`s keep a link from being both used and
  withdrawn, and a notice from being seen before the link was used.
- The partial unique index `account_password_links_one_open` allows one link per
  person that is neither used nor withdrawn. Making a link first closes every
  unused link of the person (an expired one too, as `new_link`, without an audit
  entry; a live one with an `account.password_link_withdrawn` entry).
- `password_credentials` gains `stopped_at`/`stopped_by` (both or neither): Stop
  The Current Password Now. A stopped password matches nothing at sign-in, the
  recovery sign-in or Confirm It Is You (`store::user_with_password` leaves the
  hash out). Setting a password clears the stop.
- Rows of links that ended more than 30 days ago are deleted when a new link is
  made: they are protocol state, kept that long only for the limits, the panel
  and the next-sign-in notice. Nothing else is deleted.
- `audit_log_panel_target` is made again with the three entries about a person
  (`account.password_link_made`, `account.password_link_withdrawn`,
  `account.password_set_by_link`), so they show in the person's Recent Activity.

**Withdrawing.** Withdraw Link, a newer link, Block Person
(`password_links::withdraw_for_block`, in Block's transaction) and the person's own
Change Password (`withdraw_for_own_change`, in its transaction) close the open link.
A password set with a link goes only through `/set-password/set`, which marks the
link used in the same statement that checks it is live, so two requests at once
set a password once. It is never confused with the own change: the route that ran
tells them apart.

**Administrators through a group** (Postgres migration 8, `SSO_ADMINISTRATORS`):
`users.sso_admin_provider` names the provider whose administrators group gave the role.
`apply_admin_group` in `src/api/oidc.rs` is the one rule that gives and takes it, and
`store::out_of_group_reach` is what every route that blocks or recovers another
administrator asks first (`409`; here `refused: administrator_out_of_reach`). A new
route of that kind must ask it too.

**Never reachable with a device token**: the routes are not in the device router,
and `tests/password_links.rs` (`people_and_desktop_apps_cannot_use_the_routes`)
checks a desktop app's token and a person who is not an administrator are refused
on every one. From the recovery sign-in, `GET` is allowed
(`ADMIN_ROUTES_ALLOWED_FOR_RECOVERY` in `tests/routes.rs`); making a link and
Withdraw Link are in `RECOVER_ANOTHER_PERSON_ROUTES`: both need a fresh proof there
and refuse an administrator target (`409`; `refused: administrator_from_recovery` in
the status), and Withdraw refuses yourself (security review H1, M1). `live_link`
also refuses a link made from recovery once its person is an administrator, so a
promotion before use does not reopen the chain (reset an administrator's second step,
set their password, sign in as them). The status leaves out the names of linked
desktop apps there (`null`), giving only their number.

**The command** `wemailit-server make-password-link <email> [--reason <text>]
[--keep-current-password]` works on the database in one write transaction while
the server runs, with the actor `server command`, and is not rate limited. It
prints the link on standard output once; with no `WEMAILIT_PUBLIC_URL` it prints
the path and says so on standard error.

`tests/password_links.rs` covers every rule (takes about 6 minutes: it sets real
Argon2id passwords). The web screens are tested in
`web/src/admin/passwordReset.test.tsx`, with the fake server's copy of the routes in
`web/src/api/fakePasswordLinks.ts`.

### Mailcow Control

Administration · Mail Server · Mailcow (`api/mailcow.rs`, `mailcow/`, the web client
`web/src/api/mailcow.ts` and `web/src/admin/mailcow/`) reads and changes a Mailcow
server through Mailcow's API with a key an administrator saved. It is off until set
up; nothing else in WeMailIt needs it. User documentation: [Install](install.md#mailcow-control).

**Nothing is deleted.** `mailcow::client` has only `get`, `add` and `edit` routes; there
is no delete method to call. Where a person wants to delete (a mailbox, domain, alias,
app password, quarantined or queued mail) the page explains and links to Mailcow's own
admin page. `tests/mailcow.rs` (`every_change_route_works_and_none_deletes`) runs every
change route against the fake Mailcow and checks that it never saw a delete.

**Who may do what** (enforced in `api/mailcow.rs` and the route table):

- Every `/admin/mailcow*` route is `Access::Administrator`; `tests/routes.rs` checks a
  non-administrator gets `403` and anonymous requests get `401`.
- Reads (`GET`) only call Mailcow `get` routes, on page open and Refresh, never in the
  background.
- Changes pass `require_change` in this order: not the recovery sign-in, a saved
  connection, a key Mailcow did not refuse, a read-write key, the switch on, and
  Confirm It Is You for Mailcow in this session (the first change asks for a fresh
  proof; the session is then remembered in `mailcow_confirmed_sessions`, cleared when
  the key is replaced or removed or changes are turned off). The one change route that
  skips "not the recovery sign-in" is `password_link` (Reset Password; Withdraw Link,
  which is not a change, is below): from a recovery
  session `recovery_mailbox` first needs a fresh proof (`require_proof`, every time),
  refuses the administrator's own mailbox (`409`: their address, every
  `mail_account_links` row of their person, every mail engine account they own, all
  compared with `same_mailbox_any_form`, which also matches the IDNA form of the
  domain), then refuses any mailbox that is not a WeMailIt person's who is not an
  administrator (`409`, from `links::addresses_with_role`), then runs the rest of the gate
  (`require_change_checks`) and audits `fromRecoverySignIn`. Saving a new key and
  turning changes on need a fresh proof every time. Turning changes off and removing
  the key need none (they only take power away).
  `every_change_passes_the_gate_in_order` covers the order.

**The key.** Sealed in `encrypted_secrets` (slot `mailcow_control/api_key`), in memory only in
`Zeroizing` buffers for one call, sent only in the `X-API-Key` header. No route returns
it (the status says only when it was saved and tested, and whether it is read-only);
it is not in logs, errors, `Debug`, audit rows or URLs. A new key needs Test first;
`saving_needs_proof_and_the_key_is_kept_only_encrypted` checks the database and every
answer. Test sends three requests (version, domains, then the key check: an `edit` of
a category Mailcow does not have, with no items, which a read-only key gets `403` for
and a read-write key `404`; nothing is changed), and a refused key stops at the first.

**Server-side request forgery** (`mailcow/http.rs`): the address must be an `https://`
origin (no user name or password, path, query or fragment, no numeric-looking host);
it is resolved once and every address is vetted with the engine's connect policy
(public addresses only, or a private one when the Mail Server with the same host is
marked private network; never cloud metadata); the connection goes to a vetted address;
TLS uses the platform verifier with no switch to turn it off; redirects are never
followed; 10 s per request, a size limit per call, at most 4 at once; request paths are
fixed templates with encoded parameters. `addresses_are_checked_before_anything_is_sent`
and `a_certificate_nobody_trusts_is_refused` cover these.

**Refused keys** (`mailcow/guard.rs`): Mailcow bans an address after 10 refused keys
in 10 minutes, and the ban also cuts off IMAP and SMTP from it. WeMailIt never retries
after a `401`; after 3 refusals in 600 s it sends nothing to Mailcow until the oldest
is older than the window (`429` with `Retry-After`). A refused saved key is marked in
the database and not used again by itself until an administrator tests or replaces it.
Wrong IMAP passwords from the server's address count in the same Mailcow window.
A key Mailcow has not yet accepted goes one request at a time; after taking a sending
slot each request checks whether that key was refused meanwhile and checks the guard
again, so requests queued behind a `401` are never sent
(`requests_queued_behind_a_refused_key_are_not_sent`). The First Time Setup key is
used only for the same scheme, host and port.
`a_refused_key_is_never_retried_and_the_guard_pauses_first` covers both rules.

**Writes are decided by content.** Mailcow answers `200` with `{type, msg}`; `danger`
means refused. A refused write is answered `422 mailcow_refused` with WeMailIt's own
text; a write without an answer is `502 mailcow_outcome_unknown`
(`block_sign_in_reads_first_and_writes_are_decided_by_content`). What Try Again does
then depends on the action, and the page says which:

- **State changes** (Block Sign-In, Allow, Turn Off/On of a mailbox, alias or app
  password) read Mailcow first and write only what still differs, so they are never
  made twice.
- **Add Mailbox** reads first when the mailbox's link-block row says an add was not
  confirmed: found with sign-in blocked → no second add, the audit entry carries
  `foundOnTryAgain: true`, and the answer goes on to the link (with the block carried);
  found in any other state → `409` "already exists"; not found → added
  (`add_mailbox_try_again_after_a_lost_answer_is_not_added_twice`).
- **Create App Password** cannot be told apart by reading (Mailcow keeps no secret to
  compare), so the page does not offer Create again: **Check In Mailcow** reads the list
  and looks for a new id with the same name. If there is one, nobody has its password;
  the page says so and offers **Turn It Off** (never delete). Otherwise it says it was
  not made, and Create is offered again.
- **Name, quota, access by protocol and alias targets** send the same values again,
  which changes nothing more if the first attempt took effect.
- **Add Alias**: Mailcow refuses a second add of the same address, so it is not added
  twice. **Release**: the page asks to refresh first (a released message is gone from
  the quarantine). **Retry** (queue) twice does no harm.

**Nothing sent is dropped.** An alias edit that sets addresses on a discard or
spam-training alias clears the special target in the same write; sending both is
`422` (`goto`). A setting the Mailcow version does not report (for example `eas` or
`dav` access) is refused with `422` instead of being sent. Turn Off/On of an app
password sends only `active`, never its name, and a name longer than Mailcow's 255
characters is `409`. Access By Protocol sends only the protocols the administrator
changed; just before saving the page reads the mailbox again, and if one of those moved
in Mailcow it refuses with "changed in Mailcow, review again"
(`changes_are_applied_or_refused_never_dropped`).

**Partly read pages.** Quarantine reasons and Domains' DKIM are read per item with 3
at once, an overall 20 s deadline and a 24 MiB budget. An item that fails or is not
reached is marked (`reasonsFailed`, `dkimFailed`) and the list answers `incomplete:
true`; the page shows what loaded with **Try Again**
(`a_page_with_one_failed_item_still_loads_and_marks_it`). Mailboxes whose address
WeMailIt cannot read are counted in `skipped` and named on the page, never silently
left out.

**Refusals told apart.** A refused key whose `msg` starts `api access denied for ip`
(`KeyRefusal::AddressNotAllowed`) answers that Mailcow does not allow this server's
address (add it under System → Configuration → Access → API); any other
(`authentication failed`) is a wrong key, with its own message. A `403` on a write
without that message is `mailcow_refused` ("HTTP 403") and leaves the key's kind and
the change switch alone. An answer with only `warning` entries is an unknown outcome,
never done (`answers_are_told_apart_and_every_attempt_is_recorded`).

**Block Sign-In** sets `active: 2` (mail keeps arriving). Mailcow applies it within
about 5 minutes; the page says so. **Reset Password** makes a one-time link valid for
24 hours (only its SHA-256 is stored) and blocks sign-in by default until the new
password is set on `/mailbox-password#<token>` (the token stays after `#`, so it is in
no request line or Referer; the page removes it from the address bar). WeMailIt never
shows, sets or keeps a mailbox password itself
(`reset_link_blocks_sign_in_until_the_new_password_is_set`). **Add Mailbox** makes the
mailbox with sign-in blocked and a link, and by default adds a WeMailIt person (role
User, no password) (`add_mailbox_blocks_sign_in_and_can_add_a_person`). Links are built
on the configured public address (`linkBase` in the answer), or the page's own address
when none is set.

**Link blocks** (`mailcow_link_blocks`, one row per mailbox: `blocked_at`,
`add_unconfirmed`). The row is written before the block (or the add) is sent to
Mailcow, so a block WeMailIt set for a link is always known as such. It is removed when
the write is known to have failed, when an administrator sets any state (Block
Sign-In, Allow, Turn Off/On, People's Block Person), when a link is used successfully,
and when the connection is removed or its address changes. Withdraw Link keeps it, so
the next link made for that mailbox can still lift the block. A new link for a mailbox
that is blocked **and** has a row carries the block (`blockedSignIn: true`), so using
the newest link sets the password and lifts it; a block without a row was set by an
administrator and is never lifted by a link (`staysBlocked: true`, and the page says so
before and after making the link). Using a link lifts a block only when the link
carries it, the row still exists and Mailcow still reports the mailbox blocked
(`a_new_link_carries_a_block_wemailit_set_and_never_an_administrators`). The mailbox
list marks such mailboxes (`blockedForLink`).

**Withdrawing links.** A link row is never deleted when it stops working: it is marked
`withdrawn_at`/`withdrawn_reason` (`withdrawn`, `sign_in_blocked`, `turned_off`,
`replaced`, `connection_removed`, `address_changed`, `person_blocked`) in the same write
transaction as its audit entry (`mailcow.mailbox.password_link_withdrawn`, `{target,
result, count, why}`). Block Sign-In and Turn Off withdraw before contacting Mailcow
(also when the mailbox was already so). People's Block Person withdraws them in its own
transaction, with the Mailcow box (`sign_in_blocked`) and without it (`person_blocked`:
a person blocked in WeMailIt cannot set a mailbox password through an older link);
Try Again: Block In Mailcow withdraws them in the transaction that marks the change
asked. **Withdraw Link**
(`POST /admin/mailcow/mailboxes/{address}/password-link/withdraw`) needs the
administrator role but not the change switch or Confirm It Is You, since it only takes
power away and never contacts Mailcow. From a recovery sign-in it passes
`recovery_mailbox` like Reset Password (fresh proof, not your own mailbox, only a
person who is not an administrator) and audits `fromRecoverySignIn`. `ChangeDone`
carries `linksWithdrawn`. Withdraw Link leaves the mailbox blocked (the page says
so); in a recovery session it is disabled for a mailbox without a person or of an
administrator. Making any link also deletes rows, of every
mailbox, that expired, were used or were withdrawn more than a day ago.

**Using a link.** `POST /mailbox-password/set` takes the per-mailbox lock (also taken by
Block Sign-In, Turn Off, Withdraw Link and making a link), then claims the link
(`claimed_at`) in a write transaction before contacting Mailcow, so two requests at once
set the password only once; a claim older than 60 s can be taken again. A turned-off
mailbox withdraws the link (`404`). After Mailcow answers: done, or outcome unknown →
the link is spent (the safer choice: a link that may have worked is never reusable);
refused or unreachable → the claim is released and the link works again. If the link was
withdrawn while in use and this use lifted the block, the block is sent again (another
server process would race only through that window). Errors on the public routes carry
wording for the mailbox owner only (`503 mail_server_unavailable`, never setup or key
details). Throttle: 20 tries per client in 15 minutes, IPv6 counted per /64; at 10 000
clients the oldest entry is forgotten first. Tests:
`block_sign_in_and_turn_off_withdraw_open_links`,
`withdraw_link_stops_a_link_at_once`,
`a_link_used_while_it_is_withdrawn_never_undoes_the_block`,
`two_uses_at_once_set_the_password_once_and_failures_are_honest`.

**Quotas and aliases.** Add and edit refuse a quota below 1 MiB (`422`). An alias whose
target list Mailcow sent in a form WeMailIt cannot read whole is never written back:
Edit and Turn Off/On answer `409 conflict` with a plain message
(`quotas_setup_keys_and_long_aliases_are_handled_safely`).

**The one secret shown.** A new app password is generated by WeMailIt and returned once
in the answer of `POST .../app-passwords`; it is not stored, logged, audited or shown
again (`the_app_password_is_shown_once_and_kept_nowhere`).

**Quarantine** shows sender, recipient, subject, score and reasons. Mailcow gives the
reasons only with the full message: WeMailIt discards the message (`msg`) at once and
never stores or logs it (`reads_keep_neither_mail_nor_a_private_key_and_change_nothing`).
Release also trains the spam filter and removes the item from the quarantine; the page
says so.

**Audit.** Every change and every refused or unknown attempt is a `mailcow.*` entry with
`{target, result, reason}` (`result`: `done`, `refused`, `unknown`, `unreachable`,
`failed`; `failed` means WeMailIt's own database failed, with reason `database`), never
a key, password or link. Saving a connection is recorded also when it is refused (a
read-only key with changes asked, a failed test), and Access By Protocol
(`mailcow.mailbox.protocols`), name and quota changes (`mailcow.mailbox.changed`),
quarantine releases and queue retries have their own entries. The Changes tab lists
them in words.

**For People** (`mailcow/people.rs`). People reaches Mailcow through one object-safe
trait, `mailcow_control::MailcowControl`; the real one is the adapter
`mailcow::people::PeopleMailcow`, built per request by `AppState::people_mailcow(actor)`
on this module's client (status from the saved connection, mailboxes from one
`get/mailbox/all`, and `set_mailbox_sign_in_blocked`, which reads first, sends one
`edit` only when it changes something and leaves a turned-off mailbox alone). Tests
inject a fake at the same seam (`ServerOptions::people_mailcow`,
`tests/common/mailcow_fake.rs`). Rules:

- States: a usable read-write key with changes on is `changes_allowed`; a read-only key
  or changes off is `read_only`; a key Mailcow refuses is `key_refused` (never offers a
  block); not set up is `not_set_up`.
- Failures: only a lost answer (`OutcomeUnknown`) is `not_answering` (the person shows
  "not known", pending); unreachable, paused or a database failure before sending are
  `unreachable` (nothing was sent); a missing mailbox is `no_such_mailbox`, a turned-off
  one `turned_off`.
- People's Mailcow routes (Block Person with the Mailcow box, Try Again, Allow) pass
  `MailcowControl::gate_change`, which is `api::mailcow::require_change` (changes on,
  key present, Confirm It Is You once per session). Its refusals come back as
  `Gate::Refused` with People's class (`confirm_required`, `not_set_up`, `read_only`,
  `key_refused`, `unreachable`), so Block Person can still block WeMailIt sign-in and
  report the Mailcow half not done.
- The client bounds its own calls (5 s permit, 5 s slot, 10 s request), and the adapter
  waits at most 15 s for the mailbox's lock (`Busy` after), so People does not add its
  own timeout around the change (`bounds_itself`). The change runs as its own task
  (`ChangeTasks`): the request waits for it at most its budget (20 s) and then answers
  `running`; the task still records the outcome and counts a `401`.
- Addresses are compared with `client::same_mailbox` on both sides: without regard to
  case, in the local part as well as the domain; the edit is sent with Mailcow's own
  spelling of the mailbox.
- Audit: the sign-in change is recorded once, by People (`person.*`). This module adds
  only `mailcow.mailbox.password_link_withdrawn` (with `via: people`) when blocking
  withdraws open password links.

Tests: `people_can_block_and_allow_sign_in`, `people_block_in_mailcow_in_each_state`,
`people_mailcow_changes_need_the_mailcow_confirmation`,
`people_block_withdraws_open_reset_links`,
`a_people_change_cut_off_while_mailcow_is_asked_still_records_the_outcome`,
`a_change_still_running_answers_running_and_records_later`,
`a_mixed_case_mailbox_matches_its_person`.

**Link To Me** (`api/link_to_me.rs`; its module docs give the order of the steps). An
administrator's link is a `mail_account_links` row with `linked_by` set; the queries for a
person's own mailbox leave those rows out, and `hidden_accounts` hides them as soon as the
person is blocked or no longer an administrator. Every app password it asks Mailcow for has a
row in `mailbox_app_passwords`, written **before** Mailcow is asked: `asked`, `in_use`,
`ending` (to be turned off) and `ended`; it is only ever turned off in the Mailcow it was made
in (`mailcow`) and under its own name. A new account gets its `mail_account_links` row, hidden,
before the engine commits it (`OwnerHandle::before_account_added`), so a server that stops
before the link is recorded leaves nothing that looks like the person's own mailbox.
`link_to_me::tidy`, part of the housekeeping pass,
ends the links of people who may not have them any more and turns off what is `ending` or was
asked for more than 3 minutes ago, only while changes are allowed. Turning off is an edit to
`active: 0`, never a delete. `tests/link_to_me.rs` runs it against the fake Mailcow together
with the engine's fake IMAP server, which accepts exactly the app passwords made in the fake
Mailcow (`FakeMailcow::server_with_imap`; `TestHooks::with_mailcow_ports` sends Mailcow's
ports 993 and 587 to the fakes).

**Shared Mailboxes** (`api/shared_mailboxes.rs`, `store/shared_mailboxes.rs`): the tables
`shared_mailboxes` and `shared_mailbox_people` (migration 12) hold which mailboxes are shared
and who may open them. A person's link is a `mail_account_links` row with
`linked_by = 'shared'`, shown only while their `shared_mailbox_people` row stands and they are
not blocked; it is made by the same job as Link To Me, without an administrator. Taking
somebody off the list ends the link and erases the stored app password in the same
transaction; `link_to_me::tidy` turns it off in Mailcow afterwards.

**Mail For Single Sign-On People** (`api/sso_mail.rs`, `store/sso_mail.rs`) uses the same
steps with `Kind::SingleSignOn` and `linked_by = 'single_sign_on'`. Whether a mailbox may be
connected is decided in one place, `store::sso_mail::Facts::allowed`: before Mailcow is asked,
and again in the transaction that records it. `sso_mail_sign_ins` holds the address each
provider account sent at its last sign-in; `sso_mailboxes` binds the one connected mailbox of
a person to the provider account (issuer, client id, subject) it was connected for.
`tests/sso_mail.rs` covers it; the web fake is `web/src/api/fakeSsoMail.ts`.

**Tests never contact a real Mailcow.** `tests/common/mailcowfake.rs` is a local HTTPS
fake (127.0.0.1 with a test certificate trusted only through the engine's dev-only
`test-support` hooks). The web tests (`web/src/admin/mailcow/MailcowPage.test.tsx`,
`web/src/signin/MailboxPasswordPage.test.tsx`) run against `web/src/api/fakeMailcow.ts`,
which follows the server's rules: keys starting `ro-` are read-only, `bad-` and `deny-`
are refused, `slow-` time out, and `nextTroubles` makes the next contact unreachable,
time out, lose its answer or be refused.

**Needs a real Mailcow.** Not yet tried against a real Mailcow: the key check's
`403`/`404`, the `msg` shapes of refused writes, `active: 2` on every protocol, and app
password protocols. The database holds four tables from migration 3 (migration 2 is
People And Devices) (`mailcow_control`, `mailcow_confirmed_sessions`, `mailcow_password_links`,
`mailcow_link_blocks`).

### Web UI Structure

The UI is the main mail window from the approved mockup
(`design/mockups/main-window.html`), built as React components with plain CSS.

| Path in `web/src`                                                                 | What it is                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| --------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `main.tsx`, `App.tsx`                                                             | Entry point; applies saved preferences, provides the mail source, loads the engine version                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `App.css`                                                                         | Shell styles: rail, top bar, status bar, theme menu, module placeholders                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `shell/`                                                                          | `AppShell` (layout, Ctrl+1…5 and Ctrl+K, the search box state and its 300 ms debounce), `ModuleRail`, `TopBar`, `ThemeMenu`, `SyncChip`, `StatusBar`, `ModuleEmptyState` ("Not Available Yet" pages and the Settings engine status)                                                                                                                                                                                                                                                                                                                                                               |
| `mail/model.ts`                                                                   | Domain types: `Account`, `Folder`, `Tag`, `Conversation`, `Message`, `Attachment`, `Contact`, `AgendaItem`, `MailboxOverview`, `SourceStatus`, `MailboxView`                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `mail/source.ts`                                                                  | The `MailSource` interface: everything the mail view reads, and the optional actions (`setFlags`, `moveConversations`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `mail/sampleSource.ts`, `mail/sampleData.ts`                                      | `SampleMailSource`: the built-in fictional mailbox from the mockup (desktop app and tests)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `mail/serverSource.ts`                                                            | `ServerMailSource`: the signed-in person's mail through `MailClient` (browser), and `sync()`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `mail/mailSourceContext.ts`                                                       | React context and `useMailSource()` hook                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `mail/MailView.tsx`                                                               | Mail workspace state: current folder, filter, sort, open conversation, sidebar, search results and their heading; mail actions (optimistic changes and their rollback, read after `READ_DWELL_MS`, E and Delete, focus to the next conversation)                                                                                                                                                                                                                                                                                                                                                  |
| `mail/searchText.ts`                                                              | The search text rules shared by the sample data, the fake server and highlighting (plain words, last word as a prefix, case and accents ignored, the server's limits)                                                                                                                                                                                                                                                                                                                                                                                                                             |
| `mail/FolderPane.tsx`, `MessageList.tsx`, `ReadingPane.tsx`, `ContactSidebar.tsx` | The four panes (`ReadingPane.tsx` shows HTML mail in a sandboxed frame; its helpers are in `htmlFrame.ts`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `mail/format.ts`                                                                  | Date groups, times, sizes, initials, plain-text body blocks                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `mail/mail.css`                                                                   | Styles for the four panes                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `preferences/`                                                                    | Theme and density: load and save (localStorage, wrapped in try/catch), apply as `data-theme` / `data-density` on `<html>`                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `ui/`                                                                             | `Icon`, `Avatar`, `useAsync`, and the inert-control helpers (`InertButton`, `inertProps`, `InertTooltip`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `styles/tokens.css`, `styles/global.css`                                          | Design tokens and base styles                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `styles/forms.css`                                                                | Shared form controls (fields, buttons, radios, callouts) for setup and sign-in                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `api/`                                                                            | The only code that talks to the server: `types.ts` (`SetupClient`, `AuthClient`, `MailClient`, the wire types of `api/openapi.json` and the UI's result types), `http.ts` (`/api/v1` over `fetch`, cookie session, `X-CSRF-Token` kept in memory, error and `Retry-After` handling), `fake.ts` (`FakeServer`, an in-memory server that answers HTTP like `wemailit-server`), `contract.test.ts` (checks the client and the fake against `api/openapi.json`), `clientsContext.ts` (`useSetupClient()`, `useAuthClient()`)                                                                          |
| `start/`                                                                          | What the app shows first (`resolveStart`: checking, Cannot Reach The Server, The Server Is Busy, web setup, desktop first run, sign-in, mail window) and the desktop first-run flag                                                                                                                                                                                                                                                                                                                                                                                                               |
| `setup/`                                                                          | First Time Setup from `design/mockups/first-time-setup.html`: shared frame and controls, `web/` (server wizard: `model.ts` holds validation, Review problems and the Finish payload) and `desktop/` (first run)                                                                                                                                                                                                                                                                                                                                                                                   |
| `signin/`                                                                         | Sign-in page, the sign-in card that Review also shows as a preview, and the administrator recovery page (`/recovery`, not linked from anywhere). `SignInFrame.tsx` is the sign-in layout shared by these pages, the two-step pages and setup's Welcome and Setup Is Complete (story panel, step line, `GoLabel`, `BusyStatus`, and `SignInFramePreview` for Review); `NetworkBackground.tsx` and `networkField.ts` draw the story panel's turning field of points (paused for reduced motion and hidden tabs, `still` for the preview). `setup/web/SetupSplit.tsx` puts a setup step in the frame |
| `shell/AccountMenu.tsx`                                                           | Account menu with Sign Out (web client only)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `compose/`                                                                        | The message composer from `design/mockups/composer.html` (see [Sending From The Web Client](#sending-from-the-web-client)): `ComposeContext.tsx` / `composeApi.ts` (drafts in memory, the pop-out, the last result, Sent-copy follow-up), `Composer.tsx`, `Editor.tsx` + `editingEngine.ts` + `editorModel.ts` (the editor and its allow-list), `RecipientField.tsx`, `Dialogs.tsx`, `SendResults.tsx` (toast, result card, pop-out window), `PopOut.tsx`, `sendFlow.ts` (keys and retries), `limits.ts`, `replyDefaults.ts`, `addresses.ts`, `peopleBook.ts`, `composer.css`                     |
| `admin/`                                                                          | Administration from `design/mockups/single-sign-on-people.html` and `single-sign-on-provider.html`: the side navigation (`AdminNav.tsx`), the Single Sign-On page (`SingleSignOnPage.tsx`: provider, people, Allow Re-Link, Cancel Re-Link, Remove Link, Add Person and Cancel; dialogs in `SsoPeopleDialogs.tsx`) and the Change Provider form (`ProviderForm.tsx`: notes from the server's dry run, the three save paths, Replace Secret, Remove Provider)                                                                                                                                      |
| `dev/devFake.ts`                                                                  | Development only: runs the UI against `FakeServer`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |

**Data.** Components never import the sample data. They call `useMailSource()` and use
the `MailSource` interface (`getOverview`, `listConversations`, `getMessages`,
`getBody`, `getContact`, `getAgenda`, `getRecentConversations`, `now`). In the
browser, `App` gives a signed-in person a `ServerMailSource` (kind `"engine"`, status
`state: "server"`); the desktop app uses `SampleMailSource` until the engine is
connected there. Only while the source's `kind` is `"sample"` does the UI label
anything as sample data. After **Sync**, `App` makes a new `ServerMailSource`, so every
view reloads. Bodies of server mail are loaded per message (`bodyText: null`, then
`getBody`) and rendered as React text nodes only; the server never sends HTML to the
app. A message whose HTML the server could sanitise (`MessageBody.html.status ===
"ready"`) is shown in a sandboxed `<iframe>` that loads the server's frame document
(see [HTML Mail](#html-mail)).
`renderApp()` in tests uses the sample source unless given `source: "server"`.

**Search.** A source that can search implements the optional `MailSource.search`
(`ServerMailSource` through `MailClient.search`, `POST /mail/search` with `limit: 100`;
`SampleMailSource` searches its data locally with `mail/searchText.ts`). Without it the
search box stays inert (Not Available Yet). `AppShell` keeps the typed text and the
search that runs after a 300 ms pause (Enter runs it at once; Escape or an empty box
ends it; typing in another module switches to Mail). `MailView` then lists
`search(...)` instead of the folder, with the list filter and sort applied to the
results, and the heading "Results For “…”" (count and scope) or "No Results". From a
Junk or Trash folder the search covers that folder only (`folderId`); elsewhere it
covers every other folder. Choosing a folder ends the search. Matched words are marked
with `<mark>` around React text nodes (`MessageList`), never HTML. The fake implements
the route with the same rules and `FakeServer.failingSearch` (`429 mail_busy`);
`?fake=search-busy` starts with it on.

**Search beyond the words** (design/mockups/search.html). The state lives in
`mail/useMailSearchShell.tsx`, called by `AppShell` and shared through
`MailSearchContext` (`mail/mailSearchContext.ts`): the typed text, the words searched,
the filters (`mail/searchFilters.ts` `SearchFilters`), the scope (`ScopeChoice`, All
Accounts by default, reset when the search ends), the place This Folder names, the
people for suggestions and the saved search shown. A space or Enter after a typed
shortcut reads it into a filter (`readShortcuts`, in the window; the server only ever
receives fields and plain words) and a status line says "Filter added: …". The box gets
the scope button (`ScopeButton`) and the suggestions (`search-pop`: recent searches from
`mail/recentSearches.ts`, at most 4 people from the conversations already loaded,
Search Contacts and Search Events, arrows and Enter, Delete removes a recent one; no
request per key). `MailView` sends `searchParams(...)` as `SearchQuery.params` and asks
for `pages` of 100 (Show 100 More, up to 10); `ServerMailSource.search` asks page after
page. Without the context (the mail view alone in tests) search works as before.
`mail/MailSearch.tsx` holds the chips row (`SearchChips`), More Filters, the shortcut
help, the notes (`SearchNotes`), No Results, Search On The Mail Server
(`ServerSearch`, one account after another, Stop), Result N Of M (`ResultNav`, in the
reading pane's toolbar) and Save Search; `mail/SavedSearches.tsx` the folder pane's
section. Keys: Ctrl+Shift+F More Filters, Ctrl+. and Ctrl+, next and previous result,
Alt+Down the scope. Recent searches live in `localStorage` under
`wemailit.recentSearches.<email>` (the desktop app: `this-device`), are forgotten at
Sign Out (`App.tsx`) and can be turned off in Settings → Mail → Search
(`settings/RecentSearchesCard.tsx`). The fake server implements the filters, paging
and `accounts`, `/mail/search/server` (`serverSearchHits`, `serverSearchFails`) and the
saved-search routes.

**Mail actions.** A source that can change mail implements the optional
`MailSource.setFlags` and `moveConversations` (`ServerMailSource` through
`MailClient.setFlags` / `moveMessages`, the flags and move routes with `conversationIds`
and the conversation's own `folderId`; `SampleMailSource` changes its data in memory).
Without them the toolbar's actions stay inert. `MailView` applies a change at once to
the listed conversations (`PendingChange`, one per action: removed ids and patched
`unread` / `flagged`, by conversation id, applied in order over whatever listing is
current) and takes it back when the source throws, showing the reason under the
reading pane's toolbar (`.action-error`, the reading pane's error style, with Dismiss).
When its request settles, the conversations it did not change are taken out of it, and
it stays only for listings asked for before that (`settledAt`, against the `loads`
count each listing records); the list is loaded again once, when the last action under
way that wants it has settled. A move refused as a whole brings the choice back only if
the window still shows what the move left (same view, filter, sort and search, the
conversation it opened, nothing chosen); otherwise only the rows come back. The outcome (`ActionOutcome`: `done`, `failed`,
`copiedNotRemoved`, `copiedMarkedDeleted`, `unknown`) is counted from the engine's
per-message `results` by `outcomeOf` in `serverSource.ts` (`gone` is left out); the
sentences live in `actionNotice.ts` (design/mockups/mail-actions.html, view 6), and an
incomplete outcome loads the list again. After a move the conversation below the last
one moved (else above) opens and a layout effect focuses its row. Archive or Junk
without that folder, Delete in Trash, a move to the current folder (by purpose too:
Archive inside Archive; conversations already there are left out, and if that is all of
them it says "These messages are already in Archive."), Move To across two
accounts and more messages than `limits().maxActionMessages` (`actionLimit()`) are
refused before a request. Several chosen conversations (`chosenIds`, two or more) are
sent as one request per folder (`Promise.allSettled`), at most two at a time through
`mail/actionQueue.ts` (the server's `ACTIONS_PER_PERSON` is 2 and answers a third at
once with `429 mail_busy`; the automatic mark-read shares the queue); a refused folder is taken back
alone, and the results name the folders copies stayed in per kind of outcome
(`MoveSources`). A new filter, sort, search or search folder ends the choice and closes
the menu and the picker; the menu and the picker also close when their conversations
are no longer listed. The right-click menu (`ConversationMenu.tsx`) and the Move To picker
(`MoveToPicker.tsx`) are positioned with `floating.ts` through the CSSOM (the CSP
allows no inline style). A conversation the person chose (not
the one opened for them when the list loads) is marked read with `setFlags({ seen:
true })` after `READ_DWELL_MS` (1000 ms) open. E, Delete, Ctrl+Alt+J, Shift+U, Shift+I and V
are window shortcuts (`onShortcut`) that ignore text fields, the composer, dialogs and
the open menu or picker, and act on the chosen conversations, else the open one.
Letter keys (here and X, J, K, Ctrl+A in `MessageList`) are matched by `KeyboardEvent.code`,
so they work on every layout; Ctrl+Alt+J is ignored while `getModifierState("AltGraph")`
(AltGr typing a character). Folder counts are loaded again with `getOverview()` after each
change (`ServerMailSource` drops its folder cache). Tag, More Actions and Open in New Window
stay inert.

**Undo.** `web/src/mail/undo.ts` plans the change back from the answer's results
(`planMoveUndo` needs a `movedToMessageId` for every moved message and moves back from
the answer's `targetFolderId`, the overview's folder of that purpose only as a fallback;
`planFlagUndo` groups messages by their `wasSeen`/`wasFlagged` value, leaves out messages
without one or already as the change made them, and returns null when nothing is left)
and holds the wording. `UndoNote.tsx` is the note with the Undo button; it stays mounted
from one note to the next, is held only for the note it was held for, takes the focus
on its own box while an Undo pressed on its button is under way, and reads its words out
through a `role="status"` span filled after it is in the page. `MailView` keeps one
`undoable` change, and a `changeSeq` counter makes any newer change replace it. The note
sits in the reading pane through `ReaderActions.note`, and on the phone in `.phone-dock`
above the compose button; after a partly done change the strip offers Undo through
`ActionNotice.undo`. After Undo, `restoreChoice` (armed with the list's `listId` and the
load count) chooses the conversations again once they are back in that list; another
folder, another change or a first listing without them drops it. An Undo that makes the
open conversation unread sets `autoOpenedId`, as Mark Unread does. Z and Ctrl+Z run Undo.
`recentFolders.ts` keeps the last three Move To folders per account in local storage;
`keepRecentFoldersOf` drops accounts the overview no longer has and `forgetRecentFolders`
runs at sign-out. `folderTree.ts` nests folders by their delimiter (Drafts, Sent, Archive,
Junk and Trash stay at the top level); the indent is `--depth` times
`--folder-indent-step`. `findMatch` (folderFilter.ts) finds the filter in the original
text, so letters whose lower case is longer do not shift the highlight, and accepts "/"
for " / ".

The fake implements both routes like
the server (Archive `f3`, Trash `f4` and Junk `f5` folders, new message ids after a
move) and `FakeServer.nextActions` (`refused`, `busy`, `unavailable`, `partial`, `cut`,
`copied`, `marked`, `mixed`).

**Attachments.** `getBody` lists a message's attachments with the server's `index` as
their id (inline parts are left out). A source that can download implements the
optional `MailSource.downloadAttachment` (`ServerMailSource`, through
`MailClient.attachment`, `GET /mail/messages/{id}/attachments/{index}`); the reading
pane then shows each attachment as a **Download** button, fetches the bytes into a
`Blob` of type `application/octet-stream` and hands it to the browser with an
`<a download>` (`mail/saveFile.ts`). `safeFileName` cleans the name exactly like the engine's `safe_filename` (`wemailit-core/src/file_name.rs`, used by the server's downloads and the desktop app's Save dialog; every test suite reads `api/file-name-vectors.json`), and the reading pane and the composer's forward list show and label attachments only by that cleaned name.
In the desktop app the source has the optional `MailSource.saveAttachment` instead
(`ServerMailSource` with `desktop`, through `TauriMailClient.saveAttachment`): the same
Download button sends only the message id and the index to `mail_save_attachment`, and
the app asks where to save with its own Save dialog and writes the file (see
[Desktop Mail Commands](#desktop-mail-commands)). The page never gets the bytes. A
closed dialog (`cancelled`) shows nothing; a failure shows in the same place as on the
web.
Nothing is opened, previewed or rendered, and names and types are shown as text only.
One download runs at a time per message view; a refusal (`413`, `429 mail_busy`,
`404`…) is shown under the attachments in the reading pane's error style. Without
`downloadAttachment` (`SampleMailSource`) the attachments stay inert ("Open …", Not
Available Yet), and **Save All** is inert everywhere. The fake answers the route with
real bytes (`response: undefined` in the recorded exchange, as the answer is not JSON),
`413` above 40 MiB and `FakeServer.nextDownloads` for `busy` and `unavailable`.

#### Sending From The Web Client

Composing is offered only with the server's mail: `App` passes `ComposeServices`
(the `MailClient`, a `PeopleBook` and `onSent`) to `AppShell` when the source is the
`ServerMailSource`. Without them (`SampleMailSource`, the desktop app) `useCompose()`
answers `available: false` and New Message, Reply, Reply All, Forward and the quick
reply stay inert.

- **Routes.** `GET /mail/limits` once per session (the limits are never hard-coded
  in the UI): `App` makes one `sharedLimits` loader (`api/sharedLimits.ts`) for the
  mail source's `actionLimit()` (asked when the mail window opens) and the composer
  (asked once a draft exists), so the route is fetched once; a failed request is not
  kept and is asked again on the next call; `POST /mail/accounts/{id}/send`; `GET
/mail/accounts/{id}/sent-copies/{key}` to follow a `pending` Sent copy (every 3 s,
  up to 10 times, then the lists reload). After a send `onSent` bumps the source
  revision, so every view reloads through the normal data paths.
- **Keys and retries** (`sendFlow.ts`). One idempotency key (`crypto.randomUUID()`)
  per press of Send, reused only for that press's automatic retries: an answer that
  never arrived (`ambiguous`: network error, 408, a 5xx without a WeMailIt code) is
  retried after 1, 3 and 6 s; `429 mail_busy` after its `Retry-After` (at most 10 s).
  Everything else is final. An unknown outcome (`502 send_outcome_unknown`, or the
  last attempt still ambiguous) shows **May Have Been Sent** and the composer then
  offers only Open Sent Folder and Close: there is no Send button, and Ctrl+Enter does
  nothing. `http.ts` maps answers to `SendResult`; `send()` never throws.
- **The quote rule.** A reply or forward fetches the original with `getBody` for the
  quote. Until that has loaded or failed (`quotePending` in `Composer.tsx`), Send is
  `aria-disabled` with a hidden explanation in `aria-describedby`, and neither a click
  nor Ctrl+Enter sends. If it failed, a `callout warn` in the composer's banners says
  the original is not included and why, and Send works: the message goes out without
  the quote. Tests use `FakeServer.bodyHold` and `failingBodies`.
- **The From address** is chosen among the person's own accounts; the request carries
  that account's address, and the server refuses any other (`422 not_allowed`).
- **Attachment limits** (`limits.ts`). Each file at most `maxAttachmentBytes`, at most
  `maxAttachments` files, and subject + text + HTML (UTF-8) + files at most
  `maxMessageBytes`, exactly the engine's check, so the meter counts the text too.
  Encoding overhead never blocks a draft the meter allows: `maxRequestBytes` is 2 ×
  `maxMessageBytes` + 1 MiB, base64 adds a third and JSON at most doubles text whose
  control characters are removed (`normaliseText`); the real request body is still
  checked against `maxRequestBytes` before it is sent.
- **Forwarded attachments** (sending round two). A forward lists the original's
  attachments (the body's `forwardable` ones, whose ids are the server's indexes) under
  Include Attachments From The Original, all ticked; `Draft.forwardLeftOut` keeps the
  unticked ids. The ticked ones go in the request as `forwardAttachments` (indexes) and
  count in `checkAttachments(files, textBytes, limits, forwarded)` like attached files
  (`forwardedTooLarge` marks one over the per-file limit **Too Large**; Send is held
  while there are problems). Their bytes are never downloaded or uploaded by the
  browser. A `forwardAttachments…` field error (the original lost a file meanwhile)
  asks the person to untick it.
- **Replied and Forwarded marks.** `Conversation.answered`/`forwarded` and
  `Message.answered`/`forwarded` (from `answered`/`forwarded` on the summaries and
  `flags.answered`/`flags.forwarded` on messages) show as faint reply and forward icons
  in the message list's indicator column and in the reading pane's message header, and
  are named in the row's and header's accessible names ("Replied", "Forwarded").
- **The editor** is our own small `contenteditable`, no rich-text library: the browser's
  editing commands (`editingEngine.ts`, `document.execCommand`, deprecated but still
  the only API with native undo) change the DOM, and `editorModel.ts` reads it back
  through an allow-list into a small model (paragraphs, line breaks, bold, italic,
  underline, bulleted and numbered lists, quotes, links). Links must be `http:`,
  `https:` or `mailto:` without credentials (`safeHref`). Pasted and dropped HTML is
  parsed in an inert `DOMParser` document (no scripts run, no images load), reduced
  to the allow-list and inserted as DOM nodes built with `createElement`; attributes
  are never copied (a `span`'s bold or italic style is read, for Google Docs). The HTML
  that is sent is built from the model with every value escaped (`toHtml`), and a
  plain-text alternative (`toText`) is always sent. Plain Text mode sends no HTML. The
  quoted original is plain text, and the UI never uses `dangerouslySetInnerHTML`.
- **Drafts** live in `ComposeProvider` state for the life of the tab and are never
  written to `localStorage`, `sessionStorage` or the server; the draft indicator says
  "Kept In This Tab". Recipient suggestions (`PeopleBook`) come from addresses in the
  person's loaded mail, in memory, at most 2000.
- **Shortcuts.** In the composer: Ctrl+Enter sends, Escape closes (asking first when
  there is text), Shift+Ctrl+O pops out or docks, and Ctrl+K inserts a link while the
  focus is in the message text. The shell's Ctrl+K (search) ignores events the
  composer already handled (`defaultPrevented`).
- **Pop Out** is an in-page window (`PopOut.tsx`); the main window is `inert` meanwhile.
- **Tests.** `compose/editorModel.test.ts` (the allow-list, hostile pastes, links,
  plain text), `compose/composeHelpers.test.ts` (addresses, limits, reply defaults, key
  reuse and retries) and `compose/Composer.test.tsx` (the composer against `FakeServer`
  after a Mailbox Login: validation, every result, no resend after an unknown outcome,
  a lost answer retried with the same key, limits from the server, drafts not stored,
  shortcuts, Reply / Reply All / Forward). `FakeServer` has knobs for this:
  `nextSends`, `sentCopyMode`, `refuseMarks`, `limits`, `transmitted` (with the file names sent, forwarded ones included), `markElsewhere`, `dropAttachments`, `addAttachment` (a file of a message, inline with or without a Content-ID), and the recipient addresses
  `refuse…` and `unknown@example.test` (`web/src/api/fake.ts`).

**Unbuilt features.** Controls for features that do not exist yet use `InertButton` or
`inertProps(label)`: they stay focusable, carry `aria-disabled="true"` and an
`aria-describedby` pointing at a hidden "Not Available Yet" text, do nothing when
pressed, and show a shared "Not Available Yet" tooltip on hover and focus. Do not wire a
control to fake behaviour; make it inert until the feature exists.

**CSP.** The desktop app's Content Security Policy, and the one `wemailit-server`
sends with the web UI, are `script-src 'self'; style-src 'self'` with no
`unsafe-inline` (the server's also has `connect-src 'self'`, `frame-src 'self'` for
the HTML mail frame, and `frame-ancestors 'none'`; the desktop app's has `frame-src
http://wemailit-mail.localhost wemailit-mail://localhost` for its mail frame scheme). Do not add `<style>` blocks, `style="…"` attributes in HTML, or inline
scripts. The only runtime styles are genuinely dynamic values set through the CSSOM (the
storage and attachment meter widths and the tooltip position), which the policy allows.

User documentation for the window is in [mail-window.md](mail-window.md); update it
when the window changes.

**Start-up.** In a browser the app first asks `GET /api/v1/setup/status`, then
`GET /api/v1/auth/session`, then `GET /api/v1/auth/methods`, and shows setup, the mail
window, the sign-in page, or (signed out at `/recovery`) the recovery page. A `503`
answer (`server_busy`, or a proxy's own 503 page without a code) shows **The Server Is
Busy** with the line "The server is busy right now. Wait a moment and try again." Any
other failure (no answer, a network error, any other status) shows **Cannot Reach The
Server**. Both have Try Again; the app never falls through to the mail window.

**Talking to the server.** `http.ts` follows `api/openapi.json`: errors are
`ApiError` bodies (`code`, `message`, `fields`, `retryAfterSeconds`). The CSRF
tokens come in response bodies (`csrfToken` from the setup session, sign-in, setup
completion and `GET /auth/session`) and are kept in memory only, one for the setup
session and one for the sign-in session; every POST with a session sends the matching
one as `X-CSRF-Token`. A reload gets the session token again from
`GET /auth/session`. A `422` from `/setup/complete` lists field paths such as
`administrator.password` or `signInMethods.singleSignOn.providers[0].issuer`;
`serverProblems()` in `setup/web/model.ts` maps them back to wizard steps and fields. The desktop app (Tauri) skips the server and shows its first
run until a local flag (`wemailit.firstRunDone` in localStorage) is set.

**Secrets.** Setup and sign-in passwords, client secrets, the Mailcow API key and the
Setup Code live only in React state and request bodies: never in localStorage,
sessionStorage, URLs or logs. Tests check this.

### HTML Mail

HTML mail is hostile input. It is sanitised on the server, in Rust, and shown only in
a sandboxed frame whose document has its own strict policy. The app's page never
receives HTML.

**Flow.** `GET /mail/messages/{messageId}/body` returns the plain text (what Reply
and Forward quote, and what search indexes, both unchanged) and `html: { status,
remoteImagesBlocked, imagesRemoved }` (`null` without an HTML part). For `ready`, the
reading pane renders `<iframe src="/api/v1/mail/messages/{id}/html" sandbox="allow-popups
allow-popups-to-escape-sandbox" referrerpolicy="no-referrer" title="Message From …">`.
Every other status (`too_large`, `too_complex`, `timed_out`, `unsafe`, `busy`) shows the
text in the app with a notice; the frame document falls back the same way. The body
route asks for the status only (`OwnerHandle::html_status`), the frame route for the
document (`OwnerHandle::render_html`); both share one sanitisation through the
engine's outcome cache (below), so opening a message sanitises it once.

**Outcome cache** (`wemailit-core/src/html_cache.rs`). Outcomes (the refusal, or the
sanitised HTML up to 4 MiB, or for a larger one only its status and counts) are kept in
memory, keyed by owner, message id and the body's version (its length and a SipHash of
its bytes with a key chosen at random when the engine starts). A lookup happens only
after the owner's own scoped load of the message succeeded and must match all three,
so one person's result never answers for another, nor for other content. At most 1024
entries and 64 MiB, least recently used first out, and at most a quarter of either per
person: a person over their share loses their own oldest entries, never someone
else's. A larger result shows by sanitising again, which counts against the person's
display budget below like any other sanitisation. `timed_out` is remembered only for a
while (the machine may just have been busy): 10 seconds the first time, then 1 minute,
then 10 minutes for each further time-out of the same message in a row (see
**Time-out backoff** under **Containment**); every retry is charged to the display
budget, a time-out 10 times over. A panic in the sanitiser is `unsafe` and remembered like the other
refusals. An owner's entries are dropped when one of their accounts is removed or a
sync removes messages (or fails); work that started before such a flush does not put
its outcome back (an epoch counter, any owner's flush: simpler, and it only costs a
sanitisation). Nothing is written to disk.

**Display limits.** Only a sanitisation (a cache miss) counts: at most
`max_html_renders_per_owner` (2) at once per person and `html_render_burst` (60, then
one more per `html_render_interval`, 1 s) per person, then one of the engine's
`max_html_renders` (4) slots, waited for at most one second; one person may hold at
most half of the slots. Any of these refusing gives `busy`: the body route reports
`html.status: busy` and the frame route shows the text with a notice. The sanitiser
stops itself at `html_time_budget`: it checks the deadline between every stage (MIME
parsing, inline parts, the pre-filter, each pass), while the tokenizer and the tree
builder run, and in `ammonia`'s attribute filter, which keeps nothing once the deadline
has passed and fails the pass. Each pass's bounded run gets a third of the time left,
so that `ammonia`, which runs the same parser and more but cannot be interrupted, still
fits. The caller stops waiting one second later at most (with the helper process,
see **Containment** below: the worker is killed one second after the deadline and the
caller waits one more), and a late result is still cached.

**Worst case per sanitisation** (measured in a release build on the development
machine with an allocation-counting allocator, default limits, peak above the starting
heap): a 2 MiB newsletter with 5 MiB of inline images, 69 MiB and 0.6 s; 98 000 nodes
at the node bound, 39 MiB and 0.6 s; a table followed by 2 MiB of line feeds (the tree
builder keeps one "pending table text" entry of about 24 bytes per token until the
table text ends, in the bounded run and again in `ammonia`, one after the other),
52 MiB and 1.0 s, shown; the same with 2 MiB of `&` or `<` (one token per character
reference), 64 MiB, refused or timed out within 1 s; 2 MiB of U+0000, 2 MiB (156 MiB
before the pre-filter dropped them). The pending table text cannot be refused earlier
(the tree builder makes no sink call until the text ends) and is bounded by one entry
per input byte. Adding the largest contributions the measured shapes did not reach
(400 000 copied attributes of about 40 bytes, 9 MiB of rewritten attribute values,
100 000 kept parse errors of up to about 60 bytes, 100 000 text nodes of about 140
bytes) to the newsletter gives an _estimated_ bound of about 120 MB per
sanitisation, so about 480 MB for the four engine-wide slots. That is why
`max_html_renders` stays at 4 by default; raising it raises that total in proportion.
Time: the deadline (2 s), plus at most one 128-byte chunk of tree building past it in
the bounded run and one `ammonia` pass that started before it; the step and escape
budgets keep such a pass to well under a second (measured: the largest accepted
inputs above take 0.2 to 0.4 s per pass).

**Containment** (`wemailit-core/src/html_worker.rs`). The limits above are a model of
what `ammonia` and `html5ever` cost, and each review of that model found a cost it had
missed. So the server does not run the sanitiser in its own process: each sanitisation
(a cache miss) runs in a short-lived helper process, and a miss in the model costs one
message shown as text, not the server. The in-process limits all still apply inside
the helper; the helper is the backstop, not a replacement.

- **Who runs it.** `EngineOptions::html_worker`: `HtmlWorker::InProcess` (the default:
  tests, the desktop app) or `HtmlWorker::Process(WorkerCommand { program, args })`.
  The `wemailit-server` binary passes its own executable with the hidden subcommand
  `html-worker` (`WorkerCommand::current_exe`): on Linux the literal path
  `/proc/self/exe`, which the kernel resolves at `exec` time to the image the server
  is running, so an executable replaced on disk (an upgrade in place) never gives a
  running server a worker of another version; if `/proc` is not mounted, and on other
  platforms, `std::env::current_exe` (the path it was started from: there a replaced
  file is what new workers start, and a protocol mismatch shows as `busy` until the
  server restarts). `WEMAILIT_HTML_WORKER=in-process` runs the sanitiser in the
  server instead: a debug build logs a warning, a release build refuses to start
  unless `WEMAILIT_HTML_WORKER_ALLOW_IN_PROCESS=1` is also set (the error says why).
  The core does not depend on the server: the server's `main` calls
  `wemailit_core::html_worker_main(stdin, stdout, heap_limit)` for `html-worker`
  before anything else (no configuration, logging, database, network or secrets),
  refuses further arguments and a terminal on standard input (exit 2), and the
  subcommand is not in `--help`. At start-up the server runs
  `html_worker::self_check` (sanitises a tiny message once through the helper) and
  logs an error if that fails (HTML mail is then shown as text), and logs which
  limits apply on this platform.
- **The worker's limits**, set after reading a fixed 20-byte preamble (magic, protocol
  version, memory limit, CPU seconds) and **before** reading the request:
  - Linux, first (each best effort; a refusal leaves the limits below in force, and
    the containment tests check that each took effect): `oom_score_adj` 1000, so the
    kernel's out-of-memory killer (host-wide or the container's memory limit) picks a
    worker before the server; `coredump_filter` 0, so no mapping goes into a dump;
    and `PR_SET_DUMPABLE` 0 (through `rustix`, the maintained safe wrapper, as the
    workspace forbids `unsafe`). `RLIMIT_CORE` 0 alone is not enough: when the host's
    `core_pattern` pipes dumps to a crash handler (systemd-coredump, apport) the
    kernel ignores `RLIMIT_CORE` and the handler would receive an image of the
    worker's memory, which holds a private message; a non-dumpable process is never
    dumped. The two writes come before the `prctl`, because a non-dumpable process's
    `/proc/self` files belong to root.
  - Linux: `RLIMIT_DATA` = the memory limit. This is the one that bounds heap growth:
    since Linux 4.7 it counts every private writable mapping, so glibc's `brk` heap,
    its `mmap`ed large blocks and per-thread arenas (reserved `PROT_NONE`, counted as
    they are made writable) and thread stacks alike; an allocation past it fails and
    Rust aborts the worker. `RLIMIT_AS` (address space) = the limit plus 1 GiB, only a
    backstop for older kernels, because address space also counts the executable,
    libraries and arena reservations that are never filled, so a tight `RLIMIT_AS`
    would refuse ordinary messages. **Caveat:** a kernel booted with
    `ignore_rlimit_data` (or older than 4.7) does not enforce `RLIMIT_DATA` for
    `mmap`; `RLIMIT_AS` (the limit plus 1 GiB) is then the binding limit, so a worker
    may use up to about 1.25 GiB at the default. The Linux test
    `linux_rlimit_data_stops_an_allocation_with_sigabrt` fails on such a host.
    `RLIMIT_CPU` = the time left plus 2 s (soft; hard one more), a second kill should
    the parent die; `RLIMIT_NOFILE` 16; `RLIMIT_FSIZE` 0; `RLIMIT_CORE` 0. Limits are
    only lowered, never raised. Through the `rlimit` crate.
  - Every other platform (Windows, macOS): no operating-system memory limit is used
    (the `win32job` crate, the maintained safe Job Object wrapper, offers no
    per-process memory limit, and calling the API directly would need `unsafe`). The
    server binary there installs a capped global allocator (`cap` crate, unlimited in
    the server); the worker sets the cap to the memory limit and an allocation past it
    aborts the worker. This bounds the Rust heap, which is where the sanitiser
    allocates; it does not count thread stacks. On Windows the parent also puts each
    worker in a Job Object with kill-on-close (`win32job`), so a server that dies
    leaves no worker behind.
  - Everywhere: the parent's wall-clock kill (below).
- **Starting it** (`html_worker::run`): `tokio::process::Command` with
  `kill_on_drop(true)`, `env_clear()` (on Windows `SystemRoot` only), working directory
  `/` (Windows: the executable's directory), standard input and output piped and
  standard error discarded (never logged), no other handles (Rust opens every file
  and socket close-on-exec or not inheritable; SQLite opens with `O_CLOEXEC`; a Linux
  test checks the worker holds exactly descriptors 0, 1 and 2 while its parent holds a
  listener and a database), no console window on Windows. The process is started (and
  on Windows put in its Job Object) inside `spawn_blocking`, on every platform: on
  Windows starting a process takes about 45 ms, which would otherwise block a runtime
  thread. `kill_on_drop` is unaffected: if the display call is dropped meanwhile, the
  finished task's output, the child, is dropped and killed. The worker's sanitising
  thread (8 MiB stack; in-process: the runtime's 2 MiB blocking threads) is started
  before it reads the request, so a thread that cannot start is never a message's
  doing; that thread reads the request and sanitises.
- **Protocol** (little-endian; a frame is magic, `u32` payload length, payload, `u64`
  FNV-1a checksum of the payload). Request: the preamble, then a frame `WMHq` holding
  the ten `HtmlLimits` as `u64`, the time left in microseconds, the HTML, and the
  inline parts (Content-ID, bytes), at most 128 MiB; the worker refuses anything after
  it. The MIME parsing stays in the server (it already parses every message for the
  body); judging the inline images, which parses hostile bytes, happens in the worker
  as part of `sanitize`. Response: a frame `WMHr` holding `0, problem` or `1, remote
images blocked, images removed, HTML`. The parent reads at most `16 ×
max_html_size + 2 × max_html_images_total + 256 × max_html_elements + 1 MiB`
  (about 56 MiB at the defaults, far above any sanitised output) and accepts a result
  only from exactly one complete frame whose checksum matches **and** exit status 0;
  a worker killed while writing never yields a partial document.
- **The parent's memory per sanitisation.** The parent writes the request straight
  from the message's own HTML and inline parts: the preamble, the frame header, the
  small encoded fields and the parts are written in 64 KiB steps through a 64 KiB
  buffer, the checksum computed step by step, so no step holds a runtime thread long
  and the request is never copied (before: the payload, the frame and the whole
  request were each built as a buffer, about three copies of the request at the peak
  and one kept while the worker ran, up to 3 × 7 MiB at the default limits and
  3 × 80 MiB at the largest). The response is read (bounded as above) into one buffer,
  then checked and decoded in `spawn_blocking` (checksum and UTF-8 check), and the
  HTML is taken out of that buffer without a copy (before: a second copy, on a runtime
  thread). So the parent now holds the message's parts (which it holds anyway) plus
  one response, at most about 56 MiB at the defaults.
- **Outcomes.**

  | What happened                                                                                                                                                                                                                                                                                        | Outcome                                                                     |
  | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------- |
  | A complete, checked frame and exit status 0                                                                                                                                                                                                                                                          | the worker's own outcome                                                    |
  | Killed at the deadline plus 1 s (the worker checks the deadline itself and normally answers `timed_out` first)                                                                                                                                                                                       | `timed_out`, remembered with backoff (below)                                |
  | Killed by a limit or a signal (on Linux an allocation past `RLIMIT_DATA` aborts with `SIGABRT`; the CPU limit sends `SIGXCPU`), crashed, exit 4 (a panic past the sanitiser's own catch, or the answer could not be written), any other non-zero exit, or a truncated, malformed or oversized answer | `too_complex`, remembered, so a poison message is not retried on every open |
  | Exit 2 (the request did not decode: a protocol mismatch, such as an executable replaced while the server runs) or 3 (the limits or the sanitising thread could not be set up: memory pressure, a transient `EAGAIN`)                                                                                 | `busy` (the text with a notice), not remembered                             |
  | The worker could not be started                                                                                                                                                                                                                                                                      | `busy`, not remembered                                                      |

  Exit statuses 2 and 3 are written only by the worker's own code before it has read
  the message, so they are faults of the host, not of the message; remembering them
  as `too_complex` would hide a message that displays fine for as long as the entry
  lives. They and a failure to start are logged at error level, without content, at
  most once a minute (`FAULT_LOG_INTERVAL`, with the number of similar faults since the
  last one logged; the rest at debug level), so a persistent fault does not flood the
  log. The display slots (per person and engine-wide) and the burst budget apply
  unchanged and are held until the worker has been reaped; the caller stops waiting
  at the deadline plus 2 s at most.

- **Time-out backoff.** A message that times out holds a display slot for the whole
  budget plus the kill grace (about 3 s) where an ordinary message holds one for
  milliseconds, so two people opening only such messages could otherwise keep all four
  slots taken. Two measures: a `timed_out` outcome is remembered for 10 s the first
  time, 1 minute the second time in a row and 10 minutes from the third (same message,
  same body version; the count starts again when the body changes, when another
  outcome is remembered, or when the entry is evicted; `html_cache.rs`); and a display
  that times out costs `TIMED_OUT_RENDER_COST` (10) starts of the person's display
  budget instead of one (`html_render_burst`, 60, one back per second), so someone
  opening only messages that time out can hold a slot about a third of the time.
- **Trust.** The worker's output is used as sanitised HTML: it is the same code on the
  same input, and moving it to another process changes only what a failure costs. A
  worker taken over by memory corruption in the parser could write anything, exactly
  as the same code in-process could (and would then own the server); the frame's
  sandbox and content policy stay the second line of defence for that case. What the
  parent does not trust is that the worker _finished_: only a complete, checked frame
  from a worker that exited normally counts.
- **Memory.** `EngineLimits::html_worker_memory`, `WEMAILIT_HTML_WORKER_MEMORY_MB`,
  default 256 MiB, at most 64 GiB, at least `EngineLimits::min_html_worker_memory()`:
  128 MiB + 36 × `max_html_size` + 10 × `max_html_images_total`, 250 MiB at the
  defaults (enforced by `EngineLimits` validation and by the server's configuration,
  with an error that says why). Measured in the worker itself (debug build on Windows
  through the capped allocator, so the Rust heap including the worker's copies of the
  request; the smallest limit at which each still shows, by bisection): a table
  followed by 2 MiB of line feeds 57 MiB (about 28.5 bytes per HTML byte, the worst
  shown shape per byte), 2 MB of ordinary newsletter HTML 17 MiB, 4.8 MiB of inline
  PNGs with almost no HTML 40 MiB (about 8.3 bytes per image byte: the request and its
  copy, the base64 `data:` URL, and that URL again in each pass), the two together
  60 MiB, 98 000 nodes 19 MiB. The factors are the measured worst with about a quarter
  more; the base covers what the other bounds allow whatever the size (about 45 MB in
  the estimated bound), the 8 MiB thread stack, the executable's data and, on Linux,
  the C library's arenas, which `RLIMIT_DATA` counts. Messages that would be refused
  anyway may be refused for memory instead (same outcome). A test shows the newsletter
  and the heaviest shapes at exactly the minimum, on Linux under `RLIMIT_DATA`. At most
  `max_html_renders` (4) workers run at once: plan for 4 × 256 MiB = 1 GiB in the worst
  case, though a worker uses only what its message needs; give the container a memory
  limit (see [Install](install.md)), and the out-of-memory killer then takes a worker
  (`oom_score_adj` 1000) before the server.
- **Cost** (release build on the development machine, Windows 11, medians of 41
  runs, 9 for the largest; in-process → helper process): a 12-byte message 0.07 ms →
  45 ms; a 33 KB newsletter 6.4 → 50 ms; 250 KB 48 → 94 ms; 1.3 MB 244 → 308 ms. So
  about 45 ms per sanitisation (65 ms for the largest), almost all of it starting a
  process on Windows; Linux was not measured (process start-up there is usually a few
  milliseconds). It is paid once per message: outcomes are remembered. A worker pool
  would remove the start-up cost but keep state between messages; it is not built,
  and is a possible follow-up if the cost shows on Linux.
- **What it does not bound**: loading the raw message and the server's own MIME
  parsing of it stay in the server, outside the boundary: the raw message is at most
  `max_body_size` (`WEMAILIT_MAIL_MAX_MESSAGE_MB`, 64 MiB by default) and the
  extracted parts at most `max_html_size` plus `max_html_images_total` (and 256
  inline parts), and that parsing runs on a blocking thread within the display slots
  and the deadline, as for the body; the message's parts, which the server holds
  while the worker runs. On Windows and macOS (development only; production is the
  Linux container): memory a worker uses outside the Rust heap (thread stacks, the C
  runtime), CPU time beyond the wall-clock kill, core dumps and the out-of-memory
  killer's choice (none of the Linux hardening applies), and a worker outliving a
  crashed server on macOS (Windows has the Job Object). A worker that has been taken
  over can still do what the server's user may do for up to the deadline (it is not a
  sandbox: no seccomp, namespaces or separate user).
- **Linux tests** (`crates/wemailit-server/tests/html_worker.rs`, each skipped with a
  message elsewhere; also run as an unprivileged user without capabilities by the CI
  job `rust:linux-containment`): the worker's `/proc/self/limits` and hardening
  (non-dumpable, `oom_score_adj` 1000, `coredump_filter` 0); `allocate` at a 64 MiB
  limit ends by `SIGABRT` in under 10 s (so `RLIMIT_DATA` is enforced); exactly
  descriptors 0, 1 and 2 while the parent holds a listener and a SQLite database; a
  spinning worker whose parent was killed is gone within its CPU limit plus a margin.
  The start-up self-check and the real-sized messages at the minimum memory run on
  every platform. The built image is started with the `compose.yaml` settings
  (read-only filesystem, no capabilities, a `postgres:18-alpine` database on an internal
  network) by the pipeline's `images` and `release` jobs (`scripts/smoke-image.sh`),
  which check that it starts, is healthy and created its schema; they do not run
  these containment tests inside it.

**Sanitiser** (`wemailit-core/src/html.rs`, ammonia 4 on html5ever, an HTML5 parser):

- An allow-list of formatting elements (text, headings, lists, tables, `a`, `img`,
  `font`, `center`…). `script`, `style`, `iframe`, `object`, `embed`, forms and
  controls, `base`, `meta`, `link`, `svg`, `math`, `template`, `noscript`, `title`,
  `xmp`, `plaintext` and similar are removed **with their content**; other unknown
  elements are unwrapped (their text stays). Comments and doctypes are dropped.
- Attributes: per element (`a href`; `img src alt width height border`; table and font
  presentation attributes) plus `align dir lang style valign` anywhere, each value
  checked (sizes, small numbers, colours, keyword sets, text up to 1000 characters).
  Never kept: event handlers, `id`, `name`, `class`, `srcdoc`, `srcset`, `ping`,
  `formaction`, `xlink:href`, `background`, and `title` on any element (a tooltip on an
  element inside or around a link shows over the link and could fake its destination).
- Links: parsed with the `url` crate; only `http`/`https` with a plain host and no
  user name or password (`is_plain_link_host`: an IPv4 or IPv6 address, or a name of
  ASCII letters, digits, `.` and `-` only, so international names are kept in their
  `xn--` form and a host with `_`, `!`, `~`, `$`, `&`, quotes, brackets, `+`, `,`, `;`,
  `=`, a backtick or braces drops the link, which the `url` crate would otherwise let
  through and Windows' URL handlers could read differently; this is visible: such
  links now show as plain text on the web too), and `mailto` with one plain address only (`?subject=`, `body=`, `cc=`,
  `bcc=` and other header fields are dropped; the percent-decoded address must be
  `local@domain` with a local part of ASCII letters, digits and `. ! ' * + _ ~ -` and
  dot-separated domain labels of letters, digits and `-`, so several recipients, a
  decoded `?`, `&`, `,`, `;`, `#`, `%`, spaces or control characters refuse the link).
  `colspan` and `span` are lowered to 100 and `rowspan` to 1000. Written back in the
  parser's canonical
  form, with `rel="noopener noreferrer nofollow"` and `target="_blank"`; a link longer
  than 2048 bytes loses its address (its text stays). Relative URLs are dropped. The
  browser's status bar shows the real destination on hover.
- Images: remote sources (an absolute URL with a host such as `http`, `https` or
  `ftp`, and protocol-relative `//host/…`) are removed and counted
  (`remoteImagesBlocked`); `cid:` references are resolved against the message's own
  inline parts (exact, then case-insensitive Content-ID); `data:` sources must be
  base64. Either way the bytes are sniffed (PNG, JPEG, GIF, WebP only; never SVG), the
  header must declare at most 40 megapixels and 8192 pixels a side (PNG `IHDR`, GIF
  logical screen and every frame, JPEG start-of-frame, WebP `VP8 `/`VP8L`/`VP8X`), an
  animation at most 100 frames (GIF, APNG) and 160 megapixels in all, animated WebP is
  refused, and a header that cannot be read refuses the image; the readers walk only
  the capped bytes and at most 300 000 blocks, chunks or segments (a GIF of 1-byte
  sub-blocks is refused rather than walked), with checked arithmetic. Each inline part
  (at most 256 per message, in message order, the first of equal Content-IDs ignoring
  case kept) is judged once before sanitising into a verdict and a pre-encoded
  `data:` URL, so an `<img>` costs a map lookup however often the part is shown; at
  most 2000 image sources are examined per message (the rest lose their source and
  count as removed), and all embedded images together may declare at most 100
  megapixels. Images are capped per image and in total in bytes, and embedded as
  a `data:image/…;base64` URL in the document, so the frame loads nothing. Anything
  else (relative paths, `file:`, `javascript:`…) is removed and counted
  (`imagesRemoved`); an `<img>` without `src` shows as a dashed box with its `alt`
  text. A source with a scheme outside the list `ammonia` is given
  (`SCHEMES_TO_FILTER`, about forty common ones) is dropped by `ammonia` before the
  count, so it is not counted.
- CSS: `<style>` blocks are dropped. Inline `style` attributes are **kept through a
  parsed allow-list** (cssparser): colours, fonts, text, margins, padding, borders,
  widths and heights, table and list properties, `display` (a few values), `float`,
  `clear`. Non-negative lengths with caps (2000 px, 100 em…; no viewport units),
  colours as `#hex`, names or `rgb()`/`hsl()` with plain numbers. No `url(`,
  `expression`, `@import`, `behavior`, escapes (any backslash refuses the attribute),
  `position`, offsets, `z-index`, `transform`, `background`, `opacity` or `cursor`.
  Every value is re-written from checked tokens, so the output is canonical.
- **What keeps the output safe** is its shape, not a re-parse check: every emitted
  element is on the allow-list, and the list has no raw-text or RCDATA element
  (`script`, `style`, `textarea`, `title`, `xmp`…), no foreign (SVG, MathML) and no
  template element, so the serialised text parses back into the same kinds of nodes;
  every attribute is allow-listed and its value checked; text and attribute values are
  escaped by html5ever's serialiser; comments and doctypes are dropped. The sandbox
  and the frame's policy come on top.
- **Canonical output**: the result is cleaned again until it no longer changes (at most
  five passes; usually two, more for `<pre>` followed by several line feeds, since the
  parser drops one leading line feed per pass and the serialiser does not put it
  back). Output that keeps changing is refused (`unsafe`, the text is shown). This
  makes the stored and compared output stable; the corpus test checks that every
  output is a fixed point.
- **Bounded parsing** (`html_bound.rs`): before every `ammonia` pass the same parser
  (`html5ever::parse_fragment` in a `div` context with default options, as
  `ammonia::Builder::clean` parses; the default has scripting on, so `noscript` is raw
  text in both, which a test pins; a test checks both use the same html5ever in
  `Cargo.lock`) runs on the same input into a counting sink with integer handles and
  no document. It counts every node the tree builder creates and the depth of every
  node attached (also when the adoption agency algorithm or foster parenting moves
  nodes), and stops at twice `max_html_elements` nodes (and as many text nodes),
  twice `max_html_depth`, a bound on the work of such moves, the attribute budgets,
  `max_html_tree_steps`, `max_html_parse_errors`, a fixed budget of serialiser scans,
  or its share of the deadline. Every element created, copies of recreated formatting
  elements included, and every `add_attrs_if_missing` (a repeated `<html>`), is
  charged its attribute count and the bytes of the names and values: at most
  `max_html_attributes` in all, `max_html_element_attributes` on one element and
  `html_attribute_bytes_ratio` times the pass's input in bytes plus 1 MiB (the first
  pass: the message's own length; the allowance lets sloppy mail that leaves a
  `<font face=… size=… color=…>` open, recreated in every later paragraph, through,
  while the count bounds the copies). Without that,
  `<p><b a1 … a1000>x` followed by `<p>x` repeated kept a thousand attributes (40 bytes
  each in `ammonia`'s document) per four bytes of input: about 2 GB for a 210 KB
  message, measured at small scale and extrapolated. Input is fed in 128-byte chunks
  and the clock is read at every call that changes the tree (comparing a new
  formatting element with the earlier ones copies and sorts their attribute lists
  without any call to the sink); after a bound the sink records nothing and the next
  chunk is not fed. This catches
  what a tokenizer count cannot: `<p><b title=1></p><p><b title=2></p>…` makes the
  tree builder recreate every earlier `<b>` in each round (quadratic: 1000 rounds,
  20 KB, would create half a million elements), and `<svg><style>` (or `plaintext`,
  `title`, `textarea`, `iframe`, `noembed`…) is an ordinary element in foreign content,
  after which markup goes on. `ammonia` runs the same parser on the same input, so it
  creates exactly the counted nodes.
  **What `ammonia`'s document (`RcDom`) does that is not O(1)**, each charged:
  `append_before_sibling` walks the parent's children to find the sibling and inserts
  into them, for text too (foster parenting does this for every token misplaced in a
  table: `<p>` × 100 000, `<table>`, then 1.8 million line feeds measured at small
  scale as about 47 s of uninterruptible work in `ammonia`, in 2 MiB); a
  `remove_from_parent` walks and removes; `reparent_children` moves every child;
  `add_attrs_if_missing` walks the attributes. The sink keeps every node's child count
  _including text nodes_, modelled exactly as `RcDom` makes and joins them (a test
  checks the counts against a model of `RcDom` on random input), and charges the
  parent's child count (plus one) per call against `max_html_tree_steps` (50 million
  by default, about 15 ms). `RcDom` keeps every parse error until it is dropped (one
  per byte for `<table><b>` and line feeds), counted against `max_html_parse_errors`
  (100 000). `html5ever`'s serialiser, for every `&` or 0xC2 byte (U+00A0…) in a text
  node, looks for the next `<` or `>` in all the rest of the node (2 MiB of `&`
  measured 113 s); those scans are charged exactly for text and as an upper bound for
  attribute values, against 5·10⁹ bytes (about 0.1 s). Fed in 128-byte chunks, the
  tokenizer can only split text into more tokens than `ammonia`'s single read, so the
  per-token counts here are at least `ammonia`'s. Everything else `RcDom` does per
  call is O(1) (appending, joining text with an amortised push), and `ammonia`'s
  cleaning walks each node once except `selectedcontent`, whose ancestors it walks
  (the pre-filter drops that tag).
- **Pre-filter** (`html_filter.rs`, defence in depth, so that a miss in the bounded
  run's model of `ammonia`'s memory cannot take the server down): before the first
  pass, the html5ever tokenizer reads the message and the filter writes it out again
  with only the attributes the sanitiser could keep on that element (plus `encoding` on
  `annotation-xml`, which changes how the tree is built; `image` keeps `img`'s), values
  at most as long as the sanitiser accepts (8 KiB, `style` 4 KiB, an image's `src`
  unlimited), at most 16 per tag; comments, doctypes, processing instructions and
  CDATA (a bogus comment to this tokenizer) are dropped, text is written with `&`, `<`
  and `>` escaped and values with `&`, `"`, `<` and `>` escaped, in double quotes. Tag
  names are written as the tokenizer read them, so tags whose name has a character
  outside `a`–`z`, `0`–`9`, `:`, `_`, `-` (`<a<b>`, `<x"y>`) are dropped (no element
  the sanitiser keeps has such a name; the unknown element would be unwrapped anyway).
  So every `<` in its output begins a tag it wrote, which reads back as itself, and no
  later tokenizer, in any state, can find a tag with other attributes: the tree builder
  never sees a long attribute list, whatever the bounded run thinks. It also drops
  `selectedcontent` tags (unwrapped anyway; `ammonia` walks the ancestors of each) and
  U+0000 in text (ignored by the tree builder in body and table content, kept as one
  or two parse errors each; in a `colgroup` it would close the `colgroup`, the only
  structural difference). For fidelity the filter's tokenizer switches to raw text after
  `style`, `script`, `title`, `textarea`, `xmp`, `iframe`, `noembed`, `noframes`,
  `noscript` and `plaintext` as the tree builder does in HTML (all removed with their
  content); in foreign content (`<svg><style>`) that text stays text where the tree
  builder would read markup, which can only remove content. Then `ammonia`'s attribute
  filter allows itself at most four times the pass's input plus 1 MiB of values it
  writes anew (links, styles, lowered spans; images have their own limits), and fails
  the pass beyond: an independent bound on what `ammonia` allocates for attributes
  (the bounded run's byte budget is what stops `<p><b style="…4 KB…">x` + `<p>x`
  repeated, which measured 8.7 KB of `ammonia` memory per copy). **Residual risk**: the
  number of nodes `ammonia` builds still rests on the bounded run alone (an exact run
  of the same parser, not an estimate), and `ammonia`'s own parse cannot be
  interrupted. Four review passes each found a cost in `RcDom`, its serialiser or the
  tree builder that the counting model had missed, so the server now runs the
  sanitiser in a helper process with a memory limit and a wall-clock kill (see
  **Containment** above): a cost the model misses ends that one worker, and the
  message is shown as text (`too_complex` or `timed_out`). What remains: each worker
  may use up to its memory limit (four at once by default), the parent's own MIME
  parsing is not contained, on platforms other than Linux the limit is the allocator's
  (Rust heap only, no CPU limit), and with `WEMAILIT_HTML_WORKER=in-process` or in the
  desktop app the in-process model is the only defence.
- Limits (`EngineLimits`, see [Resource Limits](#resource-limits)): size before
  parsing; the pre-filter; the bounded run; exact counts on the result; the deadline; a
  panic in the pre-filter, the bounded run or `ammonia` is `unsafe` (caught with
  `catch_unwind`; `html.rs` refuses to compile with `panic = "abort"`, which would make
  that a crash).

The shared corpus is `api/html-mail-vectors.json` (137 cases: script and event
handler variants, `javascript:`/`vbscript:`/`data:` schemes with entity, whitespace
and case tricks, namespace confusion (`svg`/`math`/`style`/`noscript`/`template`),
comment and CDATA tricks, CSS attacks, `cid:` and `data:` images, protocol-relative
and relative images, `title` around links, `mailto` header fields, several recipients
and encoded smuggling, table spans, copied formatting elements with many or large
attributes, a `font` left open in every paragraph (shown), foster parenting before
a table and a parse error per byte (refused), U+0000, odd tag names and
`selectedcontent` (dropped, text kept), deep nesting, size limits; a generated case is `prefix` followed by
`repeat` `times` times). `html_tests.rs` checks each case's expectation and the general rules (no
`<script`, no `on*=`, only allowed tags and attributes, only the three link schemes and
raster `data:` images, styles that are fixed points), plus a deterministic random
"tag soup" run. It also runs the formatting-reconstruction and `<svg>` families at
small sizes (refused within the bound, never more nodes recorded than the bound),
attribute copies (charged and refused), a random run checking that no tokenizer or
tree builder reading the pre-filter's output sees an attribute it should have
dropped, images with crafted headers (tiny files declaring huge sizes or many frames,
1-byte GIF sub-blocks, overflowing sizes), one inline part shown thousands of times,
and the image source and pixel caps. A model of `RcDom` in the tests (children in a
`Vec`, text nodes joined as `RcDom` joins them, its steps and the serialiser's scans
counted as they happen) checks on 1500 random inputs and the node-moving shapes that
the bounded run has exactly its child counts and text nodes and at least its steps,
parse errors and scans; foster parenting (text, character references, elements), the
adoption agency's removals and moves, the parse error flood and long runs of `&` and
U+00A0 are run at small sizes (charged, then refused at the budget).

**Known limit.** The frame shows mail the way mail programs do, including text the
sender hides with allowed styling (`display:none`, white on white, tiny fonts). That
cannot reach WeMailIt or run anything, but a message can contain text the reader does
not see.

**The frame document** (`wemailit-server/src/api/mail_html.rs`, built with
`wemailit-core/src/frame_document.rs`, which the desktop app's mail frame shares): a fixed head
(`<meta charset>`, `<meta name=referrer content=no-referrer>`, one fixed `<style>`
whose SHA-256 is in the policy) and the sanitised body, or the escaped text with a
notice. Headers: `Content-Security-Policy: default-src 'none'; img-src data:;
style-src 'sha256-…'; style-src-attr 'unsafe-inline'; base-uri 'none'; form-action
'none'; frame-ancestors 'self'; sandbox allow-popups allow-popups-to-escape-sandbox`,
`X-Frame-Options: SAMEORIGIN`, `nosniff`, `no-store`, `Referrer-Policy: no-referrer`,
`Cross-Origin-Resource-Policy: same-origin`, `Accept-Ranges: none`,
`X-DNS-Prefetch-Control: off`. The handler marks
its response with `FrameDocument`, and `headers::security_headers` then sets this
policy instead of the API's (only under `/api/`). `HEAD` is `405`. Errors are small
documents with the same status (the `404` is identical for foreign, missing and
malformed ids); unauthenticated, recovery and single sign-on requests get the usual
JSON `401`/`403` from the access guard.

**How the frame authenticates.** It does not need anything of its own: loading an
`<iframe>` from the app's page is a same-origin navigation, so the browser sends the
`SameSite=Lax` session cookie, and the route is an ordinary `Mail` route. Nothing
inside the frame authenticates, because the document loads no subresources (images
are embedded). So there is **no token** to leak, replay or log, and no separate image
route. A request the browser marks as not a same-origin frame load (`Sec-Fetch-Dest`
not `iframe`, or `Sec-Fetch-Site` not `same-origin`) is `403`, so another site cannot
open the document even as a top-level page. The same rule covers every other mail
read: the access guard answers `403` to a `GET` or `HEAD` mail request whose
`Sec-Fetch-Site` is present and not `same-origin`, so a link in a message (a
top-level navigation that carries the `SameSite=Lax` cookie) cannot make the reader
download one of their own attachments, or show their mail data, from the WeMailIt
origin. The app reads mail with same-origin `fetch`; clients that are not browsers, and
old browsers, send no such header and are answered as before.

**Isolation.** No `allow-scripts` and no `allow-same-origin`: the document runs no
script and has an opaque origin, so it cannot read the app's cookies, storage or DOM,
even if something got past the sanitiser. `allow-popups` and
`allow-popups-to-escape-sandbox` are there only so that links can open in a new tab as
normal pages. The UI policy gained `frame-src 'self'` (already allowed by
`default-src 'self'`; stated so a later change cannot widen it).

**In the desktop app** (`apps/desktop/src-tauri/src/mail_frame.rs`, `links.rs`). The
same frame, with the same `sandbox` attribute, loads the document from a custom URI
scheme the app registers in Rust (`register_asynchronous_uri_scheme_protocol`), not
from a server or the `asset:` protocol:

- **Address**: `http://wemailit-mail.localhost/{messageId}` on Windows (how Tauri
  presents a custom scheme to WebView2), `wemailit-mail://localhost/{messageId}`
  elsewhere. `TauriMailClient.htmlUrl` builds it with Tauri's `convertFileSrc` from a
  plain positive id only; outside the app it is null and the text is shown.
- **Answer**: only `GET` of `/{id}` (digits, no sign, no leading zero, at most 18 of
  them), no query, on that host, from the main webview. Another method or a query is an
  empty `400`; anything else an empty `404` (with `nosniff`, `no-store` and
  `Content-Security-Policy: default-src 'none'; sandbox`). For a valid id the handler
  does what the server route does, with the local owner's `OwnerHandle`: the
  owner-scoped lookup, `render_html` (through the HTML helper process that
  `engine_host` sets up), else the text with the same notices (the busy notice says
  "WeMailIt is busy" instead of "The server is busy"), as the same document from
  `frame_document`, with the same `FRAME_HEADERS`. Engine errors are small documents
  with the commands' status and fixed text (`404 Not found.` for a missing or foreign
  message). At most 30 seconds per document (`504` after).
- **Policy**: the server's, except `frame-ancestors` names the app window's origin
  (`http://tauri.localhost`, or the development server's origin in development) instead
  of `'self'`, and there is no `X-Frame-Options`: the frame's origin is the scheme's,
  not the window's, so `'self'` and `SAMEORIGIN` would forbid the window to show it.
  The window's own policy (`tauri.conf.json`) gained `frame-src
http://wemailit-mail.localhost wemailit-mail://localhost` and nothing else.
- **No IPC from the frame.** The frame's address is a different origin from the
  window's; the sandbox (no `allow-same-origin`) makes its real origin opaque, so a
  request from it carries `Origin: null`, which Tauri's IPC refuses before any
  permission check; it can run no script (no `allow-scripts`, and the policy's
  `default-src 'none'` and `sandbox`); Tauri injects its scripts into the main frame
  only. The capability lists only the app's own commands, no remote URL and nothing for
  the scheme (a test reads `capabilities/default.json`). Note that Tauri's permission
  check counts every registered custom scheme as a "local" origin, like the app's own
  pages; what keeps the frame out is that it can send no IPC request at all, not the
  permission check.
- **Links and windows** (`links.rs`). The main window is opened by `lib.rs` from its
  configuration (`create: false` in `tauri.conf.json`) with two handlers. Navigation:
  the window may load only the app's own origin; every other address is refused and
  nothing opens (the mail scheme too: the document is shown only inside the frame), so
  a script in the window cannot open outside programs by navigating. New windows: never
  created. Every mail link has `target="_blank"` (the sanitiser's), so a click asks for
  a new window; only this handler can open something outside. It refuses the window
  and, for `http` and `https` with a plain host (`is_plain_link_host`, as the
  sanitiser) that is not this computer (`localhost`, `*.localhost`, a loopback or
  unspecified IP address: `127.0.0.0/8`, `0.0.0.0`, `::1`, `::` and their IPv4-mapped
  forms) and without a user name or password, or a `mailto` address of one plain
  address with no `?` query or `#` fragment (the sanitiser drops those), at most 2048
  bytes long (the sanitiser's `MAX_HREF_BYTES`), and with no `"`, `^`,
  `|`, `<`, `>`, backtick, whitespace, control character or stray `%` in the address,
  opens it in the default browser or mail program with the `open` crate
  (`shellexecute-on-windows`: `ShellExecuteExW` directly, never PowerShell or an
  Explorer fallback), from Rust, on a thread of its own. At most 3 open at once, then
  one a second (`OutsideLimiter`); more are dropped quietly (`link_rate_limited` in the
  log). `file:`, `javascript:`, `data:`, UNC paths and every other scheme are refused,
  and nothing opens. The window has no opener, shell or dialog permission. Logs name
  the decision only, never the address.
- **Remote images** stay blocked exactly as on the web (the same sanitiser and policy);
  there is no Load Images control.

**Layout and accessibility.** No script measures the document, so the frame has a
fixed height (`--mail-frame-h`, 480 px), scrolls inside and can be dragged taller
(`resize: vertical`). In the dark theme the frame asks for a dark document (below). The frame's `title` is
"Message From <sender>" (the name cut to 80 characters); it sits in the tab order after
the message header.

**Dark theme** (`wemailit-core/src/frame_dark.rs`). With `?dark=true` (desktop: the
`-dark` suffix) the document is `Page::Dark`: the class `wm-dark` on `<html>` turns the
one fixed style sheet dark (so the policy keeps its single hash), and `darken` changes the
colours in the sanitiser's output. It runs after the sanitiser and does not replace any of
it: it reads only the shape the sanitiser writes, copies everything but colours, and writes
only `#rrggbb` values it computed. Light backgrounds are turned over (white becomes the
page) and kept dark enough for the page's text; dark ones stay. Text keeps its colour when
its contrast with the background it is on is at least 4.5, else it is made lighter until it
is. Text the sender hid in its background's colour stays hidden, borders are turned over,
and pictures are not changed (a dark logo on a see-through background can be hard to see).
A body it cannot read is shown on the light page. Nothing about the sandbox, the policy or
the outcome cache differs, and the theme is never sent to the sender. The page picks it with
`useDarkTheme` (`preferences/useDarkTheme.ts`); a change of theme loads the document again.

**Not built**: a switch between the formatted and the plain-text version, or back to the
sender's own colours in the dark theme. "Always Load
From This Sender" and the pictures sent inside a message: see [Pictures In
Mail](#pictures-in-mail).

### Load Images

Remote pictures are blocked when a message opens; Load Images (design:
`design/mockups/load-images.html`) loads them for one message, on request. The engine
fetches them (the server, or the desktop app's own engine), never the browser or the
webview, so the page never contacts the sender's sites or sees their addresses.

**Flow.** The sanitiser lists the fetchable picture addresses of the stored message
(`SafeHtml::remote_sources`: `http`/`https`, a plain host, no user name or password,
the fragment dropped, at most 50 distinct addresses, `html::MAX_REMOTE_PICTURES`; the
rest are counted in `remote_images_over_limit`). `POST
/mail/messages/{messageId}/images` (`api/mail_images.rs`; desktop command
`mail_load_images`) runs `OwnerHandle::load_remote_images`: the owner-scoped lookup,
then **Junk** (the message's folder role) refuses with `Error::Refused` (`409
conflict`), then one load per owner, then the blocked document is prepared (the
message downloaded from the mail server if needed and sanitised), and only then one of
the engine's 8 load slots is taken (waited for 2 s, else `429 mail_busy`), so a slow
mail server never holds one; then `remote_images::Fetcher` fetches the listed addresses
not fetched already, and the message is sanitised again with them (`html::sanitize_with`, in the
helper process like every sanitisation; protocol version 2 carries the pictures). Each
picture is judged exactly like an inline part (PNG, JPEG, GIF or WebP by its bytes,
never SVG; the pixel, byte and total limits) and embedded as a `data:` URL, so the frame
document's policy stays `img-src data:` and neither the web CSP nor the Tauri config
changes. The answer, `RemoteImagesView`, has counts of images (`total`, `loaded`,
`failed`, `leftOut`), the failure reasons (`not_found`, `not_picture`, `too_large`,
`timed_out`, `unreachable`, `limited`, each once) and `asked` (whether any site was asked). The
frame then loads `GET /mail/messages/{messageId}/html/with-images` (desktop:
`wemailit-mail` scheme, `/{messageId}-images`), which serves the kept document (never
fetches) or, without one or in Junk, exactly the plain document.

**Not an open proxy.** No route or command takes an address: the client names a
message, and only the addresses the sanitiser listed from that stored message are
fetched, within the session's own accounts (`MailAccess`; a Mailbox Login session only
its account). Both routes are in the reviewed list in `tests/routes.rs`, so the
route-table tests in `tests/mail.rs` and `tests/mail_security.rs` cover them for another
person's ids, recovery and single sign-on sessions, and other accounts.

**Every request** (`wemailit-core/src/remote_images.rs`):

- `http` or `https` on port 80 or 443 only; the host resolved **once**, and refused when
  any answer is not a public unicast address (`net::classify`: loopback, private,
  link-local, shared/CGNAT, multicast, broadcast, unspecified, documentation and other
  reserved ranges, cloud metadata addresses and platform service networks (Azure's
  `168.63.129.16`, IBM Cloud's `161.26.0.0/16` and `166.8.0.0/14`, in `net.rs`
  `METADATA_V4`/`METADATA_V4_NETS`, so the mail connect policy refuses them too), and
  IPv4-mapped, IPv4-compatible, NAT64 and 6to4 forms of those; on the server also the
  operator's `WEMAILIT_IMAGES_DENY` (`net::PictureDenyList`, `EngineOptions::picture_deny`:
  addresses and CIDRs, v4 and v6, also matched in their IPv6 forms; bad syntax stops the
  server at start; it only adds refusals; the desktop has none). The lookup has its own
  5 s limit (`DNS_TIMEOUT`, `timed_out`); then connects to the checked address and checks the peer is
  exactly it (no second lookup, so DNS rebinding cannot move it). `https` verifies the
  certificate like the mail connections.
- `GET` with only `Host`, `User-Agent: WeMailIt`, `Accept` of the four picture types,
  `Accept-Encoding: identity` and `Connection: close`: no cookie, `Referer`,
  `Authorization`, client address or anything naming the person or the message.
- At most 3 redirects per picture (301, 302, 303, 307, 308), each checked again from the
  start, never from `https` to `http`, and at most 20 for the whole message
  (`MESSAGE_REDIRECTS`): a message sends at most 70 requests (`MESSAGE_REQUESTS`, 50
  pictures and 20 redirects).
- The body is counted while it streams in: at most `max_html_image_size` (2 MiB) per
  picture and `max_html_images_total` (5 MiB) for the message; a `Content-Length` over
  the cap stops it early but is never trusted. Kept only when PNG, JPEG, GIF or WebP by
  its signature (the declared type is ignored); SVG and anything else is `not_picture`.
- Connect within 5 s; the answer's head within 5 s of the request (`HEAD_TIMEOUT`); then at
  most 5 s between two parts of the body (`BODY_IDLE_TIMEOUT`) and on average at least
  16 KiB/s once 3 s have passed (`MIN_BODY_RATE`, `BODY_RATE_GRACE`), so a site that
  accepts and stalls frees its slot early (`timed_out`); the whole message within 15 s
  (`MESSAGE_TIME_LIMIT`).
- **Fairness and floods.** 6 requests per message at once, and 48 in the engine
  (`PARALLEL_ENGINE` = 8 loads × 6, so a load never waits for an engine slot because of
  another owner's stalled load; a wait is anyway at most 2 s, `SLOT_WAIT`). Per host
  (the lower-case name or address), engine-wide: 6 requests at once and 600 a minute
  (`HOST_PARALLEL`, `HOST_REQUESTS_PER_MINUTE`; at most 4096 hosts tracked, entries go
  when their minute has passed and nothing runs). Per owner (on the server: per person)
  300 requests a minute, pictures and redirects together (`OWNER_REQUESTS_PER_MINUTE`,
  `remote_images::OwnerBudget`, spent as soon as the fetch ends, also when the load then
  fails), on top of the server's 30 loads a minute. A picture over one of these, or
  waiting longer than 2 s for a slot, is not requested: reason `limited` ("held back by
  WeMailIt's limits on fetching pictures. Try Again in a minute."). So one person sends
  at most 300 requests a minute to any site (was 30 loads × 50 pictures × 4 hops), and
  the whole server at most 600 a minute to one site.
- Failures are logged at debug level with the host only (never the path, query or the
  site's answer). The server's own logs and errors carry no address.

The server adds a per-person rate limit, `mail_images` (30 a minute, `Scope::MailImages`,
`429 rate_limited`), counted before the message is looked at; the desktop command has the
same window (`Policy::image_loads`, 30 a minute). Its answer has the API's
headers (`nosniff`, `Cache-Control: no-store`, the API's CSP).

**Kept for a while.** The fetched pictures and the document made with them are kept in
memory per owner and message for 10 minutes (at most 4 per owner, 64 and 128 MiB in
the engine, counting the pictures, their addresses and the document with its listed
addresses; never shared between owners, nothing on disk), dropped at once with the HTML
cache's entries of the owner (`KeptLoads::forget_owner`: an account removed or pointed
at another server, messages gone in a sync) and, on the server, when a session of the
person signs out (`Engine::forget_loaded_images`, from `POST /auth/logout`: the cheap
hook there is; a session that only expires keeps them until the 10 minutes end). A load
that was running when they were dropped keeps nothing (an epoch). When preparing the
document with the pictures fails (for example `429 mail_busy`), the pictures fetched and
`asked` are kept for Try Again. The listed addresses of one message are capped at 32 KiB
in total (`html::MAX_REMOTE_SOURCE_BYTES`; past it they are left out like those past
50), and the HTML cache counts them in an entry's cost. so the frame can show them
and Try Again fetches only the pictures that failed. The web client does not remember a
load: collapsing the message or opening it again shows it blocked.

**In the window** (`ReadingPane.tsx` `WithRemoteImages`, texts in `htmlFrame.ts`
`imagesStrip`): the strip above the frame (`.img-note`, `role="status"`) shows the
blocked count and **Load Images**, "Loading N images…" with the frame still shown,
then "Images loaded." (accent icon), or the partial, all-failed, too-many and busy
states with **Try Again** (amber flag colour, never red), or the Junk note with no
button. The frame is shown again once (a new `key`) when pictures arrived. The sender's
view is worded by who fetched: the WeMailIt server's address on the web, the person's
own on the desktop (`MailSource.imagesFetchedBy`).

**Tests.** Unit tests in `wemailit-core/src/remote_images_tests.rs` (a local listener
on 127.0.0.1, names resolved by a fixed test resolver; nothing reaches the internet):
the refused-address table, a redirect to a private address, another port, `ftp:` or
`file:`, the redirect limit, DNS answers checked whole and used once, the byte caps
with and without `Content-Length`, the message's total, sniffing (SVG labelled PNG
refused, PNG labelled HTML kept), 404, 500, the time limit, the 50-picture limit, the
sanitiser's list and embedding (no remote address left), the report, the kept loads'
owner isolation and limits, and engine tests for Try Again and Junk; also a site that
accepts and says nothing, a body that stalls and one that trickles, a slow lookup, one
owner's stalling load not starving another and a bounded slot wait, the per-message
redirect and request budget, the per-site minute, the https-to-http redirect, the
operator deny list, the per-owner minute, forgetting an owner (also a load running
meanwhile, and removing the account) and the 32 KiB address cap. The loopback
listener is reachable only through `Fetcher::for_tests` and the server's
`TestHooks::allow_picture_loopback_port` (feature `test-support`, absent from release
builds; not settable from configuration or a client). Server tests in
`tests/load_images.rs`: the headers and policy of both routes, that nothing about the
person reaches the site, Try Again, Junk, another person's message, the rate limit,
CSRF, `WEMAILIT_IMAGES_DENY` and signing out dropping the kept pictures. Web tests in `mail/htmlMail.test.tsx`, the contract in `api/contract.test.ts`,
the desktop command in `api/tauri.test.ts` and `commands/contract_tests.rs`, and the
frame address in `mail_frame.rs`.

"Always Load From This Sender" and its list in Settings → Mail: see [Pictures In
Mail](#pictures-in-mail).

### Pictures In Mail

The reading half of `design/mockups/pictures-in-mail.html` (decisions 1–6; pictures in
what the person writes are under
[Pictures In The Text (Writing)](#pictures-in-the-text-writing)). The frame stays sandboxed with no script:
every picture action is in the app's own page.

**Engine** (`wemailit-core/src/pictures.rs`, `engine/pictures.rs`):

- `list_pictures` finds the parts with a `Content-ID` (at most `MAX_INLINE_PARTS`) whose
  **bytes** are the raster type they declare (`html::claimed_raster`: PNG, JPEG, GIF,
  WebP; a part declared one type holding another, SVG, or anything else is no picture
  and stays an ordinary attachment; the display, `mime::prepare_html`, applies the same
  rule), reads its dimensions (`html_image::inspect`, 40 megapixels and 8192 on a
  side) and decides its state exactly as the display does (`shown` within 2 MiB each and
  5 MiB together; `large` within 15 MiB each and 40 MiB together; `too_large`,
  `too_big`, `unreadable`). Nothing past 15 MiB is decoded (such a part cannot be
  checked, so it is no picture). Descriptions are the `alt` text of the `cid:` image
  (html5ever tokenizer, cleaned, cut at `MAX_DESCRIPTION_CHARS`).
- File names go through `safe_filename` (no path separators, `..`, control or invisible
  characters, reserved Windows names, trailing dots or spaces, at most 120 characters),
  and their extension is the one of the type the bytes have, never the sender's
  (`invoice.exe` holding a PNG is saved as `invoice.png`). `unique_names` adds ` (2)`,
  ` (3)`… ignoring case, cutting the stem first so the counter is never cut off; after
  `MAX_NAME_TRIES` it falls back to `picture-N.ext`, so it always ends. Save All works
  out names on the blocking pool.
- `pictures_archive` builds a **stored** ZIP (no compression, so nothing is compressed
  or decompressed on the server): at most 256 entries and `MAX_ARCHIVE_BYTES` (40 MiB),
  CRC-32 per entry, names as above. `picture_files` gives the same files to the desktop's
  Save All.
- The frame document takes `FrameOptions { with_images, large, inside }`: `large` uses
  the larger limits; in Junk the pictures sent inside are left out unless `inside`.
- **Verified sender** (`verified_sender`), checked only when all of these hold:
  the account is a Mailcow account (`AccountConfig::mailcow`, set by
  `AccountConfig::mailcow(..)` and so by Detect Settings on the desktop when the servers
  were not typed, and by the server's Mailbox Login on a Mail Server of kind Mailcow;
  cleared when the account's servers are changed away from the Mailcow layout or host);
  the message's folder is not Junk, Sent or Drafts (by role); exactly one
  `Authentication-Results` header names the account's IMAP host as its `authserv-id`, and
  it is the topmost. In that header (parsed strictly: no nested comments, no quote or
  backslash inside a comment, no repeated property in a result, every result
  `method=result` followed only by `reason=` or `ptype.property=` words) there must be
  exactly one `dmarc` result, `pass`, with exactly one `header.from` equal to the From
  domain; the message must have exactly one `From` address. DKIM results are not used.
  Anything unclear is "not verified". The rule assumes the receiving server (rspamd on
  Mailcow) adds its header on top of every message it accepts; that is still to be
  confirmed on a real Mailcow (see the open points of the Pictures mockup).
  `allow_sender_images` takes the address from the message (lower-cased), never from
  the caller, refuses in Junk and for an unverified sender (`Refused`), and stores it per
  owner and account (migration 23, `image_senders`, unique by owner, account and
  address). `remove_trusted_sender` deletes only that row; another owner's id is
  `NotFound`. Owner-scoped like every other operation (`owner_tests.rs`).

**Server** (`api/mail_pictures.rs`, mail access class): `GET /mail/messages/{id}/pictures`,
`GET …/pictures/{index}` and `GET …/picture-archive` (downloads through `download::send_file`:
`Content-Disposition: attachment` with the safe name, the content type from the bytes or
`application/octet-stream`, `nosniff`, `no-store`, `sandbox; default-src 'none'`; `HEAD`
`405`; a download like an attachment: `begin_download`, so the person's 60 a minute and
a download slot), `POST …/trusted-sender` (`409 conflict` in Junk or unverified;
CSRF), `GET /mail/trusted-senders`, `DELETE /mail/trusted-senders/{senderId}` (204;
CSRF). Every request counts towards `mail_pictures` (300 a minute per person) before
anything else; the list takes a `PictureListSlot` (2 per person, 4 on the server, `429
mail_busy` beyond); like every mail read, a `GET` whose `Sec-Fetch-Site` is not
`same-origin` is `403` (`mail::is_own_read`); another person's ids answer exactly like
missing ones. The frame
routes take `?large=true`, `?inside=true` and `?dark=true` (the dark theme). Additions and removals are audited without
the address.

**Desktop** (`commands/pictures.rs`): `mail_pictures`, `mail_trust_sender`,
`mail_trusted_senders` and `mail_remove_trusted_sender` stand for the server routes;
`mail_picture_data` hands one raster picture to the window as base64 (refused for any
other type and over 15 MiB); `mail_save_picture` uses the Save dialog; `mail_save_pictures`
asks for a folder (`rfd`) and writes each picture with `write_new_file`: a temporary file
in that folder, marked as from the internet, then `persist_noclobber`, so an existing
file is never replaced (` (2)`… up to 100 tries) and nothing is written outside the
folder (the target's parent must be the folder). The frame scheme takes the suffixes
`-images`, `-large`, `-inside`, `-dark` in that order only (`mail_frame.rs`).

**Web** (`mail/pictures.ts`, `mail/PicturesView.tsx`, `ReadingPane.tsx` `PicturedContent`,
`settings/TrustedSendersCard.tsx`): the strips (large, could not be shown, Junk, trusted
sender), **Always Load From …** next to Load Images, the list under the message
(collapsed over six), the viewer (a modal dialog drawn into the reading pane, focus kept
inside and returned to the tile, Left/Right/Escape, reduced motion respected) and the
card in Settings → Mail. A picture is shown only as a `data:` URL made from its bytes
after `sniffPictureType` agrees, and only within the page's own limits
(`hasThumbnail`: 12 megapixels and 5 MiB for a tile; `isViewable`: 24 megapixels and 15
MiB for the viewer; dimensions must be known): over them the tile keeps its icon and
the viewer says "Too Large To Show Here" with Save Picture. `parsePictureList` forces
Always Load off in Junk and for an unverified sender whatever the answer says.

**Tests.** Engine: `pictures_tests.rs` (sniffing, states and limits, descriptions, safe
and unique names, the ZIP read back, every forged `Authentication-Results` case, Junk,
another owner, removing). Server: `tests/pictures.rs` (headers and types, the ZIP,
another person's message and sender, forged senders, Junk and `?inside=true`), plus the
route sweeps in `tests/mail.rs`, `tests/mail_security.rs` and `tests/routes.rs`. Desktop:
`commands/pictures_tests.rs` (never replacing, staying in the folder, Mark of the Web,
only raster pictures to the window, shapes, the order of checks and the rate limit),
`contract_tests.rs`, `mail_frame.rs`. Web: `mail/picturesMail.test.tsx` (every mockup
state, the viewer's keyboard and focus, Save All, the phone, the Settings card, the
parsers and the desktop commands).

### Save All For Attachments

Design: `design/mockups/calendar-export-save-all.html`, views 3 to 5, decisions D12 to
D25. **Listed** attachments are the chips: every part except a picture shown in the text
(inline, `image/…`, with a Content-ID); the server, the desktop app and the page use the
same rule (`wemailit_core::save_all::listed`, `serverSource.ts` `listed`).

**Core** (`save_all.rs`, `Scope::attachments_archive`): parses the stored message, keeps
the listed parts, refuses more than `MAX_ARCHIVE_FILES` (100) or a decoded total above
`min(MAX_ARCHIVE_BYTES, max_attachment_download_size)` (`AttachmentTooLarge`), drops the
raw message, leaves out a part that would go over the limit once decoded (its index is
returned in `left_out`), names the files with `zip_names` (`pictures::unique_names_with`
with the fallback `attachment`: the shared safe-name rule, unique ignoring case,
` (2)` before the extension) and stores them with `store_zip` (no compression, no folders,
no times). Owner-scoped (`owner_tests.rs`).

**Server** (`api/download.rs` `attachment_archive`, mail access class):
`GET /mail/messages/{messageId}/attachment-archive` answers `attachments.zip`
(`application/zip`) through `send_file` like one attachment (`attachment` disposition,
`nosniff`, `no-store`, sandbox CSP, `same-origin` CORP, `HEAD` `405`), after the owner
lookup and `begin_download` (one download: two at once, 60 a minute). `413` above the
limits, `404` for a message with no listed attachments or another person's.
`x-attachments-left-out` carries the left-out indexes, comma-separated. Tests in `mail`,
`mail_security` and `attachments`.

**Desktop** (`commands/save_all.rs`): `mail_save_attachments` takes only the message id
(and, for Try Again, `again`); counted as one save, holds one download slot, asks once
for a folder (`FolderDialog::choose_for_attachments`, starting in Downloads), and writes
each listed attachment (at most 100, each at most the download limit) with
`write_new_file`, one at a time. One file's failure (`too_large`, `unreadable`,
`timed_out`, `name`: written but no name of it could be used, `WriteError::Name`) does
not stop the rest; a folder failure (the temporary file cannot be made or written,
`WriteError::Io`/`BadTarget`) stops at once. `write_new_file` shortens a long stem before
adding ` (n)`, as `unique_names_with` does. The run is recorded before the folder dialog
opens, so a second call for the message is `429 mail_busy` at once and opens no second
dialog. Each message's last result is kept in the app (`SaveAllState::finished`, the
newest `MAX_REMEMBERED` = 20 messages, folder path included) for Try Again and for
`mail_save_attachments_progress`, which returns it as `result` once no run is going (so a
message shown again shows its run or its result); the window never sends names, indexes
or paths. `allInFolder` in the answer is false once Choose Another Folder… was used while
files were already saved elsewhere. Locking the app (`MailHost::set_locked`, also what a
linked app's sign-out or block does) forgets every result and stops every run before its
next file (`run_files` also asks before each file); removing an account forgets the
results. `mail_save_attachments_progress` and `mail_save_attachments_stop` take only the
message id; Stop lets the file being written finish. The window sees only the folder's own
name, never its path.

**Web** (`mail/useSaveAllAttachments.tsx`, `mail/SaveAllAttachments.tsx`,
`mail/saveAllText.ts`): shown with two or more listed attachments; greyed from the listed
sizes above 40 MB together or 100 files, offline (web only), and after a server `413`
(an administrator's lower limit the page cannot know); greyed means `aria-disabled`, never
`disabled`, so it keeps focus and is read with its reason. The states of views 3 and 4;
the saving line ("Saving 2 of 5…", the saved count) is announced through a hidden status
at most every 3 seconds; progress is asked one question after the last answer (400 ms
apart); on mount the desktop card asks for progress once and shows a run or a remembered
result; focus moves to the result's first button (or Save All) when a run ends. On a
phone a full-width button under the attachments.

**Tests.** Engine: `save_all_tests.rs` (the listed rule, unsafe and repeated names, the
limits, left-out parts). Server: `tests/attachments.rs`, `tests/mail.rs`,
`tests/mail_security.rs` (another person's message, unsafe names made safe inside the
ZIP, the size limit, 100 files and the 101st refused, the session kinds, the
outside-origin refusal) and `tests/routes.rs`. No server test produces
`x-attachments-left-out`: with mail-parser 1.0.1 the listed sizes equal the decoded bytes
even for malformed bodies (core test `listed_sizes_match_the_decoded_bytes_for_malformed_bodies`),
so the header is a defence only; `take_within` is tested directly. Desktop:
`commands/save_all_tests.rs` (arguments, going on past one failure, the folder stop, Stop,
a lock, the bounded per-message results, the wire shapes), `commands/pictures_tests.rs`
(a long taken name, a name that cannot be used versus a folder that fails) and
`tests/mail_commands.rs` (never replacing, repeated names, Cancel, a folder failure then
Choose Another Folder…, hostile names written to disk, a second call and Stop on a real
run, Try Again per message, a lock forgetting it). Web: `mail/saveAllAttachments.test.tsx`.

### Pictures In The Text (Writing)

The writing half of `design/mockups/pictures-in-mail.html` (decisions 7–18). No table or
store change: a picture travels like an attachment, uploaded once and then kept from the
saved draft by index.

**Wire.** `SaveDraftRequest` and `SendRequest` take `pictures` (new pictures:
`{contentId, filename, contentBase64, keepDetails?}`) and `keptPictures` (on a save; on a
send it is `draft.keptPictures`): `{index, keepDetails?}`, an index of the saved copy's
parts. A new picture's Content-ID is made by the client: 32 lowercase hex digits from
`crypto.getRandomValues` and `@wemailit` (`CONTENT_ID_DOMAIN`); anything else is refused
(`invalid`). A kept picture keeps the Content-ID it has in the saved copy (printable, no
`<>"`, at most 250 characters, else refused). Every picture must be named by the HTML as
`cid:` (`not_in_text`) and needs an HTML part. The save answer lists every part of the
new copy, pictures first, with `contentId` for inline parts (`MailAttachment.contentId`,
also in the reading body for inline parts); the web client finds its pictures in it by
the Content-IDs it sent (`splitSaved`). Refusals name the place: `pictures[i]`,
`keptPictures[i]` / `draft.keptPictures[i]`, or `pictures` for more than 50, no HTML, or
a picture the HTML shows that the request does not carry; codes `not_allowed` (not
PNG/JPEG/GIF/WebP by its bytes, or a moving WebP), `too_large` (413: over 10 MiB, 16,384
px a side or 100 megapixels by the header), `details_not_removed`, `not_in_text`,
`invalid`, `duplicate`, `kept_file_missing`, `too_many`, `not_found` (on `pictures`: the
HTML shows a `cid:…@wemailit` picture that is neither in `pictures` nor kept, so a save
or send would lose it; checked even when both lists are empty). The web client never
sends such a request: a picture of a reopened draft that is not loaded and not in the
saved copy stops the save (`PicturesMissingError` in `draftRequest.ts`). Desktop commands
(`mail_save_draft`, `mail_send`) take the same fields and answer the same way.
`MailLimits` gains `maxPictureBytes` and `maxPictures`.

**Engine** (`compose/pictures.rs`, `compose/picture_details.rs`): `Draft::pictures`
(`OutgoingPicture`) and `Draft::kept_pictures` (`KeptPicture`). `prepare_pictures` runs on
the blocking pool (never an async thread): it checks the type by the bytes, the size and
the header's dimensions (no decoder runs at all), then `remove_details` unless
`keep_details`. Removing details walks the container and copies the image data byte for
byte, so nothing is re-encoded (see the module comment for what each format loses: JPEG
keeps only the orientation in a minimal Exif; PNG keeps an allow-list of chunks; WebP
drops `EXIF` and `XMP ` and fixes the `VP8X` flags; GIF drops comments and application
extensions other than looping and ICC). A walk is bounded (`MAX_STEPS`); anything that
cannot be walked to the end refuses the picture (`Error::PictureRefused`, answered with
`picture_refusal` / `picture_answer`, `MailError::picture`). `build` writes
`multipart/mixed` → `multipart/alternative` (text, `multipart/related` (HTML, pictures with
`Content-ID` and `Content-Disposition: inline`)) → attachments. Kept pictures are read from
the saved copy (`mime::kept_pictures`, `engine/drafts.rs` `sent_draft_files`) and pass the
same checks. The pictures count in the message limit. `forwardable` is now true for every
part (decision 17).

**Web** (`compose/inlinePictures.ts`, `compose/composerPictures.ts`,
`compose/PictureParts.tsx`, `editorModel.ts` `PictureBlock`): a picture is a block of the
editor model, shown in the editor as a non-editable `div.pic-line` with a `data:` URL made
from its bytes (the page's CSP allows only `data:` pictures) and sent as
`<img src="cid:…" alt="…" width="…" style="max-width:100%;height:auto">` (Small 200,
Medium 400, Large 640 CSS pixels, never wider than the picture; Original has no width).
Pasted HTML never brings a picture in (`blocksFromHtml` keeps an `<img>` only when its
`cid:` is one of the draft's own pictures; `picturesIn` counts the rest for the note).
`checkPictureFile` sniffs the type and reads the size from the header before anything
decodes it. Make It Smaller (`makeSmaller`, `createImageBitmap` with a resize and a
canvas) is the only re-encode: JPEG and WebP at quality 0.9, PNG lossless, GIF never; it
keeps no details, and a picture made smaller gets a new Content-ID. `picturePlan` keeps a
saved picture by index and uploads the others; `savePlan` and the send use it. A draft
opened from Drafts gets its pictures back (`openedDraft`) and loads them with
`client.picture`. The device's choices (`wemailit.pictures` in `localStorage`: large
photos ask / smaller / original, and Remove Location And Camera Details) are in Settings →
Mail (`settings/PictureSettingsCard.tsx`). The reading body lists pictures the text shows
in `pictureFiles` (not with the files); a forward offers them after the files, those under
50 KB unticked (`Draft.forwardPicked`). The fake API checks pictures like the engine
(`fakePictures`).

**Tests.** Engine: `compose/pictures_tests.rs` (every format's details removed, a GPS
JPEG, cut and malformed pictures refused, limits, Content-IDs, MIME structure) and
`pictures_writing_tests.rs` (fake IMAP/SMTP: uploaded once and kept by index, the GPS
JPEG gone from the saved draft and the sent message, refusals by place). Server:
`tests/draft_pictures.rs` (only one's own drafts, CSRF, limits and types, nothing stored
or sent on a refusal) and `api/drafts.rs` unit tests. Desktop: `contract_tests.rs`. Web:
`compose/inlinePictures.test.ts`, `compose/draftPictures.test.ts`,
`compose/composerPictures.test.tsx` (Insert Picture, paste, drop targets, sizes,
description, remove with Undo and Delete, Attach As File Instead, the large-photo
question, Plain Text, autosave then keep by index, no double send) and the contract in
`api/contract.test.ts`.

### Trying Setup And Sign-In Without A Server

To work on those screens without running `wemailit-server`, run Vite against the
in-memory fake server:

```sh
cd web
VITE_WEMAILIT_FAKE_API=setup pnpm dev
```

| Variable                     | Values                                                                                                          |
| ---------------------------- | --------------------------------------------------------------------------------------------------------------- |
| `VITE_WEMAILIT_FAKE_API`     | `setup`, `signed-out`, `signed-in`, `unreachable`, `desktop` (desktop first run), and the two-step states below |
| `VITE_WEMAILIT_FAKE_LATENCY` | Milliseconds per fake request, default `600`                                                                    |

With the fake on, `?fake=signed-out` (or any value above) in the address switches the
start state on reload. Two-step verification states (the fake runs on the real clock,
so a real authenticator app works with the setup key it shows):

| Value                | Start                                                                                               |
| -------------------- | --------------------------------------------------------------------------------------------------- |
| `two-step-setup`     | Signed out; policy Administrators Only, so the administrator sets it up at sign-in                  |
| `two-step-everyone`  | Signed out; policy Everyone (Mailbox Login is asked too)                                            |
| `two-step-optional`  | Signed in with it off: Account Security offers to turn it on                                        |
| `two-step-few-codes` | Signed in with it on and 2 recovery codes left                                                      |
| `two-step-admin`     | Signed in with it on and required: Turn Off is disabled; Administration lists people                |
| `sample`             | The desktop app with its sample mail, past First Time Setup: every pane of the mail window is filled |
| `mailbox` | Signed in with Mailbox Login: mail (press Sync), contacts and calendars with example data |
| `mailcow`, `mailcow-view-only` | Signed in as the administrator with Mailcow connected, changes allowed or not, and two shared mailboxes |
| `search-busy`        | Signed in; every search answers `429 mail_busy` (the search error state)                            |
| `actions-refused`    | Signed in; the next 50 mail actions answer `422 mail_action_refused` (the rollback and its message) |
| `actions-partial`    | Signed in; the next 50 mail actions change every message but the first (the partial-result message) |

Administration · Single Sign-On states (signed in as the administrator; open
Administration from the account menu, then Single Sign-On in the side navigation). The
extra people are fictional `example.test` addresses:

| Value                    | Start                                                                                                                                                  |
| ------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `sso-admin`              | The issuer changed two days ago: two people re-linked, one may re-link, three not linked (one an administrator, so Allow Re-Link is disabled for them) |
| `sso-admin-allow-admins` | The same with "Allow Administrators" on                                                                                                                |
| `sso-after`              | The issuer changed just now: nobody is linked; the notice and the bulk action show                                                                     |
| `sso-linked`             | Everyone is linked: no notice; Remove Link on every row                                                                                                |
| `sso-added`              | As `sso-admin`, with Who Gets In set to Only People An Administrator Has Added: Add Person, and two added people who have not signed in yet            |

The fake's Setup Code and test accounts are the constants at the
top of `web/src/api/fake.ts`. The fake is loaded only when `import.meta.env.DEV` is
true, so `pnpm build` never contains it, whatever the variables say.

The fake answers HTTP like the real server (same paths, status codes, bodies, cookies,
CSRF check, lockouts and the `422` field list), and the UI reaches it through the real
`http.ts`, so the UI tests exercise the HTTP client too. `src/api/contract.test.ts`
drives the client against the fake through setup, sign-in, throttling, recovery,
sign-out, Mailbox Login and reading and syncing mail, and checks every request and
answer against `api/openapi.json` (paths,
methods, listed status codes, and request and response schemas, with unknown fields
failing). After the server's API changes and `api/openapi.json` is regenerated, that
test fails until `types.ts`, `http.ts` and `fake.ts` are updated.

To try the real thing, build the UI and run `wemailit-server` (see
[Web UI And Server](#web-ui-and-server)): the server prints the Setup Code to its log.

### Installable Web App

`web/public/` holds the manifest (`manifest.webmanifest`), the icons (`icons/`, made by
`node scripts/gen-icons.mjs` from the artwork in `assets/brand`), the service worker (`sw.js`) and its offline
page (`offline.html`, `offline.css`); Vite copies them to `web/dist` unchanged.
`web/public/fonts/press-start-2p/` holds the sign-in wordmark's font (Press Start 2P,
WOFF2, converted from the upstream TTF without changing its tables) and its licence
(`OFL.txt`, SIL Open Font License 1.1), so the licence ships next to the font.
Lexend, the app's font, comes from the pinned package `@fontsource-variable/lexend`: Vite
bundles its WOFF2 files, and its licence is copied to `web/public/fonts/lexend/OFL.txt`.
`src/pwa/serviceWorker.ts` registers `/sw.js` only in a production build, in a secure
context, outside the desktop app (where it removes any older registration instead);
`pnpm dev` never registers it. The server sends `/sw.js` with `Cache-Control: no-cache`
and never a `Service-Worker-Allowed` header, and the web UI's CSP has `manifest-src
'self'; worker-src 'self'` (`headers.rs`). The desktop app has no service worker.

Rules for `sw.js` (tested in `src/pwa/sw.test.ts` and `crates/wemailit-server/tests/web_app.rs`):

- Never answer, read or store anything under `/api/` or `/auth/`, any request that is
  not a same-origin GET, or anything that could hold mail or session data.
- Store only `offline.html` and `offline.css`, at install, and only a same-origin
  `200` of type `basic` that was not redirected. Pages always come from the network
  (no cached `index.html`) and the hashed assets are not cached, so an old app shell can
  never run against a newer server.
- Change `CACHE_VERSION` when the offline page or its CSS change. To remove the worker
  from every browser, ship a `sw.js` that unregisters itself; do not just delete the file.

### Phone And Narrow Windows

`design/mockups/phone-layout.html` is the spec. `src/layout/`:

- `layout.ts`: the three modes, `phone` (below 720 px), `two` (720 to 1099 px) and
  `desktop` (1100 px and wider), and the `matchMedia` queries. `useLayoutMode()`
  (`hooks.ts`) follows the window live; `AppShell` puts the result in `LayoutContext`
  and on `.app` as `data-layout`, which `narrow.css` uses for the structure. Without
  `matchMedia` (jsdom) the mode is `desktop`, so ordinary tests see the desktop
  unchanged. Touch sizes follow `(pointer: coarse)` instead, in `tokens.css`
  (`--control-h` becomes `--touch-min`, and so on), so they apply at any width.
- `backStack.ts`: the phone's Back. Each open step (a sheet, the drawer, the reading
  screen, choosing, search, the composer) calls `useBackStep(open, onBack)`. The stack
  keeps exactly one history entry per open step (`history.state.wemailitDepth`): it
  pushes for a new step, goes back with `history.go()` when a step closes in the app,
  and closes the top steps on `popstate`. Changes are reconciled in a microtask, so
  closing one sheet and opening the next in the same click leaves the history alone. A
  reload on a step's entry goes back to the page's own entry, so it lands on the list.
  `App` makes one stack for the whole page (`usePageBackStack`, `BackContext`), so
  setup and settings have Back too, and a screen that goes away with a step open (the
  drawer, then Sign Out) still gives its entry back. On the desktop the stack is live
  but pushes nothing, as no step opens there. Outside `App` (component tests) there is
  no stack and `useBackStep` does nothing. A step's entry keeps whatever else another
  script keeps in `history.state`. Tested in `backStack.test.ts` with a fake history.
- `hooks.ts` also sets `--app-h` on `<html>` from `visualViewport` (the height above
  the on-screen keyboard) and guesses whether the keyboard is open (`data-keyboard` on
  `.app`), through the CSSOM, as the CSP forbids inline styles.
- `ui/Sheet.tsx` is the bottom sheet (portalled to `<body>`: `.reader` has
  `container-type`, which would capture fixed children). The drawer
  (`shell/Drawer.tsx`) stays mounted while closed; the mail window portals its folder
  pane into it, so its Escape, Tab and swipe listeners are native ones on the panel
  (React would pass the folder pane's events to the mail window instead).
- `test/media.ts` fakes `matchMedia` and the width (`fakeWindow`, `resizeWindow`,
  `restoreWindow`); `layout/phone.test.tsx` covers the modes, the drawer, reading and
  Back, touch choosing, Move To, the composer, search, focus, layout switches with
  something open, and that the desktop pushes no history.

### Design Tokens

Sizes, spacing and layers live in `web/src/styles/tokens.css` as CSS custom properties,
with the Compact density overrides. Colours, type and shape live in the theme file,
`web/src/styles/themes/night-field.css`, with its light and dark values. Components use
only `var(--…)` values and never name a theme. The token names and values are the mockup's, except that account,
tag and file-badge colours are named by slot or hue (`--color-account-1`,
`--tag-cyan-bg`) rather than by the sample content (`work`, `harbor`). The composer's
own tokens (`design/mockups/composer.html`, "Composer (new)") are in their own group,
with `--color-scrim` in both dark blocks of the theme.

The theme is **Night Field** (`design/mockups/redesign-directions.html`, Night Field): the
sign-in page's field of points behind the window (`NetworkBackground` with the class
`night-field`, drawn once and still), a large light headline, one cyan action, and a side column
that is dark in both brightnesses. What stands on the side column has the class `on-dark`,
which gives it the dark values whatever the page's brightness. The status and tag colours
come from WeManageIt's "Graphite" theme.

The six other directions of that mockup are planned themes (see the table in
`docs/index.md`). To add one, copy `night-field.css`, put `[data-look="name"]` on its
`:root` selectors and its `.on-dark` scope, import it after `night-field.css` in
`styles/global.css`, and set `data-look` on `<html>` where the brightness is set
(`preferences/`). The mockup's parts are in `design/mockups/redesign-directions/`;
`node design/mockups/redesign-directions/build.js` joins them into the page. The screens
beyond Mail and Administration, Mailcow follow
`design/mockups/night-field-screens/index.html` (approved; pictures of the app with
`screens.css` added).

`public/offline.css`, `public/manifest.webmanifest` and the `theme-color` lines of
`index.html` hold copies of a few values: keep them in step with the theme.

## Desktop App

The desktop app embeds the engine and loads the same UI. When the UI detects Tauri it
calls `engine_info`, asks `startup_status` whether the engine started, and reads mail
through the mail commands (see [Desktop Mail Commands](#desktop-mail-commands)).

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

The icons in `apps/desktop/src-tauri/icons` and `web/public/icons` are written by
`node scripts/gen-icons.mjs` from the artwork in `assets/brand`.
Every size is the 3D box. Browsers keep icons for a long time, so when one changes, raise
the `?v=` number after its address in `web/index.html` and `web/public/manifest.webmanifest`.

**Windows GNU toolchain note.** On `x86_64-pc-windows-gnu` the desktop crate is built as
an `rlib` only (no `cdylib`), because the MinGW linker cannot export that many symbols.
The linker also prints a harmless `.rsrc merge failure: multiple non-default manifests`
warning: MinGW links its `default-manifest.o` into every executable, beside the app's
manifest. The app's manifest, `apps/desktop/src-tauri/windows-app-manifest.xml`
(passed to `tauri-build` by `build.rs`), therefore holds everything of both:
Common Controls 6 (tauri-build's default), `asInvoker` and `longPathAware` (MinGW's).

### Desktop Crate Layout

`apps/desktop/src-tauri/src`:

| Module                       | What it does                                                                                                                                        |
| ---------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------- |
| `lib.rs`                     | Builds the Tauri app: single-instance plugin, the mail frame scheme, `setup` (which opens the main window with the link handlers), command handler. |
| `mail_frame.rs`              | The `wemailit-mail` scheme: HTML mail for the sandboxed frame.                                                                                      |
| `links.rs`                   | Where the window may go; links clicked in mail open in the default browser or mail program.                                                         |
| `main.rs`                    | Entry point: the hidden `html-worker` mode first, then the app; the capped allocator.                                                               |
| `paths.rs`                   | The data directory and the files in it.                                                                                                             |
| `engine_host.rs`             | Opens the engine in `setup`, the instance lock, `EngineState`, `startup_status`, the desktop limits.                                                |
| `secrets.rs`                 | `CredentialManagerStore`, the Windows Credential Manager `SecretStore`.                                                                             |
| `logging.rs`                 | The size-capped log file (and standard error in debug builds).                                                                                      |
| `worker.rs`                  | The `html-worker` argument and the worker body.                                                                                                     |
| `build_guard.rs`             | Builds that refuse to start as the app (see **Release builds**).                                                                                    |
| `commands/mod.rs`            | The commands the webview may call, and their Tauri wrappers.                                                                                        |
| `commands/mail.rs`           | `MailHost` and `dispatch`: every mail command, its checks and limits.                                                                               |
| `commands/accounts.rs`       | The account commands: add, list, change the password of and remove accounts.                                                                        |
| `commands/attachments.rs`    | `mail_save_attachment`: the Save dialog, the Windows file name check, the temporary-file write.                                                     |
| `commands/wire.rs`           | Argument and result types, field for field the server's.                                                                                            |
| `commands/error.rs`          | The server's error shape and codes, and the engine-error mapping.                                                                                   |
| `commands/limits.rs`         | The per-person limits and the count of work that holds the exit.                                                                                    |
| `commands/send.rs`           | Checking a send's arguments and building the draft (as the server).                                                                                 |
| `commands/sent_copies.rs`    | The in-memory Sent-copy outcomes.                                                                                                                   |
| `commands/window.rs`         | `CloseGuard`: holding the window's close while a contact has unsaved changes.                                                                       |
| `commands/link.rs`           | The WeMailIt server link commands (see **Desktop Server Link**).                                                                                    |
| `server_link/`               | The link to a WeMailIt server: check-ins, the lock, the offline count (see **Desktop Server Link**).                                                |
| `commands/contract_tests.rs` | The commands against `api/openapi.json`.                                                                                                            |

### Desktop Data And Passwords

- **Data directory**: Tauri's local (not roaming) app data directory,
  `%LOCALAPPDATA%\org.wehostit.wemailit` on Windows. It holds `mail.db` (with
  SQLite's `-wal` and `-shm`), `wemailit.log` (rotated to `wemailit.log.1` at 5 MiB,
  so at most about 10 MiB of log) and `wemailit.lock`. It is created if missing.
- **`WEMAILIT_DESKTOP_DATA_DIR`**: an absolute path that replaces the data directory,
  for development and tests (a relative path is a start-up error; empty counts as
  unset). Use it to keep a development database apart from your real one:
  `WEMAILIT_DESKTOP_DATA_DIR=G:\wemailit-dev cargo run -p wemailit-desktop`.
- **`WEMAILIT_LOG`**: the log filter (default `info`). The log holds paths, ids,
  counts and error codes, never passwords or mail content.
- **Passwords**: in Windows Credential Manager, one generic credential per account,
  target name `WeMailIt/<store id>/<owner>/<account id>` (the desktop owner is
  `local`, so `WeMailIt/3f…9a/local/7`), user name `WeMailIt`. The store id is the
  mail database's own identifier (`Engine::store_id`, 32 hex digits, kept in
  `mail.db`): two data directories (`WEMAILIT_DESKTOP_DATA_DIR`, a restored backup next
  to a new database) both have an account 1, and without it they would read, overwrite
  and on removal delete each other's password. The store is created unbound and refuses
  every call until `engine_host` binds it, right after `Engine::open` (which reads no
  secret) and before the engine is handed to anything; binding a second, different id is
  refused. The entry is not bound to the IMAP host and login: the engine's
  `SecretStore` trait passes only the owner, account and kind, so the store cannot see
  them (see [Secret Store Contract](#secret-store-contract)). **No migration**: entries in the
  older `WeMailIt/<owner>/<account id>` form, written by development builds before
  this change, are not read; add the account again (and delete the old entry with
  `cmdkey` if you like). No release ever wrote them. The blob is JSON holding every secret
  kind of the account (`{"v":1,"secrets":{"imap-password":"…"}}`), so removing an
  account is one delete. Writing over an entry that exists but cannot be decoded
  (another program's blob under our name) replaces it; any other failure to read it is
  returned and nothing is written. It may be at most 2560 bytes (Credential Manager's limit for
  a generic credential), and a password that would not fit is refused with an error
  that says so. You can see the entries in Control Panel, Credential Manager, Windows
  Credentials, or with `cmdkey /list:WeMailIt*`.
- **Persistence**: the `keyring` crate writes `CRED_PERSIST_ENTERPRISE`: the entry
  belongs to this Windows user on this machine and, on a domain with roaming user
  profiles, also roams with the profile. `keyring` 3 cannot choose
  `CRED_PERSIST_LOCAL_MACHINE`, and calling `CredWriteW` directly would need `unsafe`
  (forbidden in this workspace). On a machine without a roaming domain profile the two
  behave the same.
- **One Credential Manager call at a time.** Windows Credential Manager does not keep
  concurrent calls apart. Measured on Windows 11 (build 26200) with `keyring`'s
  `CredReadW`/`CredWriteW`/`CredDeleteW` on _different_ target names: with 8 threads
  each running write, read, delete, read on its own targets, every call reported the
  right result, yet 18 to 36 of 400 deleted credentials were back afterwards; some
  runs also saw a credential just written read back as not found, then reappear.
  Serialising only writes and deletes was worse (reads overlapping them also lose
  updates); one lock over every call gave zero, run after run. Three processes each
  doing the same on one thread at the same time hit it too. So `secrets.rs` runs
  every Credential Manager call, reads included, under one process-wide lock (a
  `backend::Session`), and a read-change-write of an entry holds it throughout,
  whichever store instance makes it. The store then guarantees, within this process:
  no lost update between two kinds of one account; a write is read back and must
  match, or the call fails; a delete (`delete`, `delete_account`) is read back and
  must be gone, or the call fails (so removing an account never reports success while
  the password is still there); only Windows' `ERROR_NOT_FOUND` counts as "no
  entry", any other failure is an error. **What remains:** another process calling
  Credential Manager at the same moment (any program: a browser, Git's credential
  helper, `cmdkey`) is outside the lock and could, by the same Windows behaviour,
  undo a write or a delete of ours after the read-back passed. The single-instance
  lock rules out a second WeMailIt; nothing can rule out other programs. The tests
  that use the real Credential Manager (`secrets.rs`, `engine_start`,
  `account_commands`, `mail_commands`) run in several processes, also other checkouts'
  test runs on the same machine, so each holds a machine-wide test lock for its whole
  run (`apps/desktop/src-tauri/tests/support/credential_manager_lock.rs`: a listening
  socket on `127.0.0.1:47613`, freed when the process ends). Without it one test
  process's calls brought back an entry another had deleted.
- **Other systems**: macOS and Linux have no store yet; `CredentialManagerStore` is a
  stub there whose every call fails, so start-up reports `credential_manager`.

### Desktop Start-Up

`setup` calls `engine_host::start`: data directory, log, Credential Manager check (a
lookup of an entry that does not exist), HTML helper command, then the engine with
`StoreLocation::File(<data dir>/mail.db)`, `ConnectPolicy::desktop()`,
`CredentialManagerStore` and `engine_host::desktop_limits()`. The managed state is
`EngineState`: `Running` or `Failed(StartupError)`; nothing panics. `startup_status`
returns `{"status":"ok","dataDir":"…"}` or
`{"status":"error","kind":"…","message":"…","dataDir":"…"|null}` with `kind` one of
`data_directory`, `already_running`, `credential_manager`, `database`,
`helper_process`. The message is fixed text; the detail goes to the log only.

**Limits.** The engine defaults are made for a shared server. The desktop raises
`max_connections_per_owner` from 4 to 16 (and `max_connections` from 64 to 16, the
one owner's share): every account belongs to the one local owner, so 4 would be
shared by background sync of all accounts, opening bodies, sending and the Sent copy.
Everything else keeps the default.

**One instance.** `tauri-plugin-single-instance` makes a second launch focus the
running window and exit; if the window was closed while work was still finishing
(see **Sends survive closing the window**), the running instance opens it again and
does not exit when that work ends. Behind it, the engine host holds an exclusive OS lock on
`wemailit.lock` (`File::try_lock`, released when the process ends, also after a
crash) while the engine is open; a second process on the same data directory gets
`already_running`. The engine alone would not stop it: SQLite in WAL mode lets two
processes open the same database.

**HTML helper.** As in the server (see [HTML Mail](#html-mail), **Containment**),
HTML mail is sanitised in a helper process: the desktop executable with the hidden
argument `html-worker`, handled at the top of `main` before Tauri starts (no window,
no log, no data directory, no secrets). Further arguments and a terminal on standard
input are refused (exit 2). The binary installs the same capped global allocator as
the server on every platform but Linux. A release build is a GUI-subsystem program;
the engine starts the worker with piped standard input and output and
`CREATE_NO_WINDOW`, which works the same. After start-up a background task runs
`html_worker::self_check`; if it fails, it logs an error and HTML mail is shown as
text. The server's glue is private to the server binary, so `worker.rs` and `main.rs`
repeat those few lines.

**Webview permissions.** `build.rs` declares the app's commands in an app manifest,
so each gets an `allow-<command>` permission and is callable only when
`capabilities/default.json` grants it. The capability lists exactly one
`allow-<command>` per command and nothing else: no `core:default` (the UI uses no
window, event, path or other core API), the window `main` only, and no `remote` URLs.
Asking before the window closes with unsaved contact changes uses two app commands
(`window_close_guard`, `window_close`) and a Tauri `Channel`, not the window or event
API, so it needs no core permission either (see **Contacts (Round Two)**).
A test keeps `commands::COMMANDS`, `build.rs`, `generate_handler!` in `lib.rs` and
the capability in step, and checks the window and the absence of `remote`. A new command
goes into all four.

**Release builds.** Tauri decides at compile time whether the window loads the
embedded UI or `build.devUrl` (`http://localhost:5173`): without its `custom-protocol`
feature, `tauri::is_dev()` is true. The Tauri CLI turns that feature on for
`cargo tauri build`; a plain `cargo build --release -p wemailit-desktop` does not, so
that binary would load whatever answers on `localhost:5173` and hand it the app's
commands. Such a build (not a debug build, in development mode) refuses to start:
`build_guard` checks before Tauri opens anything, prints why and exits with failure, and
`build.rs` prints a `cargo:warning` when it compiles one. Build a release that embeds
the UI with `cargo build --release -p wemailit-desktop --features custom-protocol` (the
crate's feature, which turns on Tauri's) or with the Tauri CLI. A build with the
engine's `test-support` feature (a dev-dependency only) refuses to start too, in every
profile; the `html-worker` mode is not affected. Its refusal prints the engine's marker
(`wemailit_core::TEST_SUPPORT`), as the server's does, so the marker text is in any
executable built with `test-support` and CI's search of the release binary for it is
meaningful. `cargo tree -p wemailit-desktop -e
normal,features | grep test-support` prints nothing: the app never links it. The CSP
adds `object-src 'none'; base-uri 'none'; form-action 'none'`.

**Desktop tests.** `cargo test -p wemailit-desktop` writes real entries to your
Windows Credential Manager under a random `WeMailIt-Test-<pid>-<time>-<n>` prefix
(never `WeMailIt/`) and deletes each one when the test ends, also when it fails. The
`Cleanup` guard checks that each delete held and lists everything under the test's
prefix with `cmdkey /list`; anything left fails the test. A regression test,
`concurrent_use_loses_nothing_and_leaves_nothing_behind`, runs set, get, delete and
`delete_account` from nine threads on three store instances for about three seconds;
with the process-wide lock removed it fails on every run and leaves entries behind.
Before that lock, parallel runs (the default) left a few entries on every run while
all tests passed: the deletes and the checks after them succeeded, and the entries
came back afterwards. Running another program that writes credentials at the same
time as the tests can still, rarely, make them fail (see **One Credential Manager
call at a time** above).

Count leftovers correctly: Git Bash turns `/list` into a path, so a plain
`cmdkey /list` there fails (and a `grep -c` after it prints 0). From Git Bash use
`cmdkey //list | grep -c "target=WeMailIt"`; from PowerShell,
`(cmdkey /list | Select-String 'target=WeMailIt').Count`. Both should print 0 after
the tests. To remove test leftovers, from PowerShell only (Git Bash mangles
`/delete:` too), and only for targets starting `WeMailIt-Test-`:

```powershell
cmdkey /list | Select-String 'target=(WeMailIt-Test-\S+)' |
  ForEach-Object { cmdkey "/delete:$($_.Matches[0].Groups[1].Value)" }
```

`tests/mail_commands.rs` runs every mail command against the engine's fake IMAP and
SMTP servers (TLS on `127.0.0.1`, passwords in a memory store); its last test checks
the store-id binding end to end with two data directories and Credential Manager,
under the same test prefix. Test data directories go
under `WEMAILIT_DESKTOP_TEST_DIR` (or the system temp directory), never your profile.
`tests/engine_start.rs` also starts the built `wemailit-desktop` executable as an HTML
worker (`cargo test --release` does the same with the GUI-subsystem release build).
On Windows a test executable that links Tauri does not start without the application
manifest (`STATUS_ENTRYPOINT_NOT_FOUND`), which `tauri-build` links into the app
binary only; `build.rs` links the same compiled resource into the integration tests
and `lib.rs` into the library's unit tests.

### Desktop Mail Commands

The mail window of the desktop app reads the embedded engine through these commands,
for the local owner only (`OwnerId::local()`, through its `OwnerHandle`). Each stands
for one route of the server and returns that route's result shape:

| Command                               | Arguments                                                                             | Result                                                                                                                                | Server route                                                                    |
| ------------------------------------- | ------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------- |
| `mail_accounts`                       | `{}`                                                                                  | `MailAccountView[]`                                                                                                                   | `GET /mail/accounts`                                                            |
| `mail_folders`                        | `{accountId}`                                                                         | `MailFolderView[]`                                                                                                                    | `GET /mail/accounts/{id}/folders`                                               |
| `mail_conversations`                  | `{folderId, offset?, limit?}` (limit 1 to 500, default 50)                            | `ConversationPageView`                                                                                                                | `GET /mail/folders/{id}/conversations`                                          |
| `mail_conversation`                   | `{conversationId}`                                                                    | `ConversationView`                                                                                                                    | `GET /mail/conversations/{id}`                                                  |
| `mail_search`                         | `{request: SearchRequest}`                                                            | `SearchPageView`                                                                                                                      | `POST /mail/search`                                                             |
| `mail_body`                           | `{messageId}`                                                                         | `MessageBodyView` (text and the HTML status, never HTML)                                                                              | `GET /mail/messages/{id}/body`                                                  |
| `mail_load_images`                    | `{messageId}`                                                                         | `RemoteImagesView` (Load Images; `409 conflict` in Junk, `429 mail_busy`)                                                             | `POST /mail/messages/{id}/images`                                               |
| `mail_limits`                         | `{}`                                                                                  | `MailLimitsView`                                                                                                                      | `GET /mail/limits`                                                              |
| `mail_sync_account`                   | `{accountId}`                                                                         | `SyncResultView` (`running` after 20 s; the sync goes on)                                                                             | `POST /mail/accounts/{id}/sync`                                                 |
| `mail_set_flags`                      | `{folderId, request: FlagsRequest}`                                                   | `ActionReportView`                                                                                                                    | `POST /mail/folders/{id}/flags`                                                 |
| `mail_move`                           | `{folderId, request: MoveRequest}`                                                    | `ActionReportView`                                                                                                                    | `POST /mail/folders/{id}/move`                                                  |
| `mail_send`                           | `{accountId, request: SendMessageRequest}`                                            | `SendResultView`                                                                                                                      | `POST /mail/accounts/{id}/send`                                                 |
| `mail_sent_copy`                      | `{accountId, idempotencyKey}`                                                         | `SentCopyView`                                                                                                                        | `GET /mail/accounts/{id}/sent-copies/{key}`                                     |
| `mail_filters`                        | `{accountId}`                                                                         | `FiltersView` (Filters; `unavailable` and `sign_in_refused` are results, not errors)                                                  | `GET /mail/accounts/{id}/filters`                                               |
| `mail_save_filters`                   | `{accountId, request: {version, rules}}`                                              | `FiltersSaveResult`                                                                                                                   | `PUT /mail/accounts/{id}/filters`                                               |
| `mail_apply_filter`                   | `{accountId, request: {mode, rule}}`                                                  | `FilterApplyResult` (Apply To Mail Already Here)                                                                                      | `POST /mail/accounts/{id}/filters/apply`                                        |
| `mail_vacation`                       | `{accountId}`                                                                         | `VacationView` (Vacation Reply; `unavailable` and `sign_in_refused` are results; its own 60 a minute window)                          | `GET /mail/accounts/{id}/vacation`                                              |
| `mail_save_vacation`                  | `{accountId, request: {version, timeZone, vacation}}`                                 | `VacationSaveResult` (the filters' 30 a minute window)                                                                                | `PUT /mail/accounts/{id}/vacation`                                              |
| `mail_address_books`                  | `{}`                                                                                  | `AddressBooksView`                                                                                                                    | `GET /mail/address-books`                                                       |
| `mail_contacts_sync`                  | `{accountId}`                                                                         | `ContactsSyncView` (after at most 2 s)                                                                                                | `POST /mail/accounts/{id}/contacts/sync`                                        |
| `mail_contacts_sync_status`           | `{accountId}`                                                                         | `ContactsSyncView`                                                                                                                    | `GET /mail/accounts/{id}/contacts/sync`                                         |
| `mail_contacts_query`                 | `{request: ContactQueryRequest}`                                                      | `ContactPageView`                                                                                                                     | `POST /mail/contacts/query`                                                     |
| `mail_contact`                        | `{contactId}`                                                                         | `ContactView`                                                                                                                         | `GET /mail/contacts/{id}`                                                       |
| `mail_contacts_complete`              | `{request: CompleteRequest}`                                                          | `CompletionView`                                                                                                                      | `POST /mail/contacts/complete`                                                  |
| `mail_contacts_senders`               | `{request: SendersRequest}`                                                           | `SendersView`                                                                                                                         | `POST /mail/contacts/senders`                                                   |
| `mail_contacts_forget_recent`         | `{request: ForgetRecentRequest}`                                                      | `ForgottenView`                                                                                                                       | `POST /mail/contacts/recent/forget`                                             |
| `mail_contact_create`                 | `{bookId, request: CreateContactRequest}`                                             | `ContactSaveView`                                                                                                                     | `POST /mail/address-books/{id}/contacts`                                        |
| `mail_contact_update`                 | `{contactId, request: UpdateContactRequest}`                                          | `ContactSaveView`                                                                                                                     | `PUT /mail/contacts/{id}`                                                       |
| `mail_contact_copy`                   | `{contactId, request: CopyContactRequest}`                                            | `ContactSaveView`                                                                                                                     | `POST /mail/contacts/{id}/copy`                                                 |
| `mail_contacts_delete`                | `{request: ContactIdsRequest}`                                                        | `DeleteResultsView`                                                                                                                   | `POST /mail/contacts/delete`                                                    |
| `mail_contacts_deleted`               | `{}`                                                                                  | `DeletedContactsView`                                                                                                                 | `GET /mail/contacts/deleted`                                                    |
| `mail_contacts_restore`               | `{request: ContactIdsRequest}`                                                        | `RestoreResultsView`                                                                                                                  | `POST /mail/contacts/deleted/restore`                                           |
| `mail_contacts_export`                | `{request: ExportRequest}`                                                            | `{saved, count}` (the app's Save dialog writes the file)                                                                              | `POST /mail/contacts/export`                                                    |
| `mail_list_create`                    | `{bookId, request: CreateListRequest}`                                                | `ListSaveView`                                                                                                                        | `POST /mail/address-books/{id}/lists`                                           |
| `mail_list_update`                    | `{listId, request: UpdateListRequest}`                                                | `ListSaveView`                                                                                                                        | `PUT /mail/lists/{id}`                                                          |
| `mail_list_copy`                      | `{listId, request: CopyListRequest}`                                                  | `ListSaveView`                                                                                                                        | `POST /mail/lists/{id}/copy`                                                    |
| `mail_list_undo`                      | `{changeId}`                                                                          | `ListSaveView`                                                                                                                        | `POST /mail/list-changes/{id}/undo`                                             |
| `mail_contact_lists`                  | `{contactId}`                                                                         | `ContactListsView`                                                                                                                    | `GET /mail/contacts/{id}/lists`                                                 |
| `mail_contact_duplicates`             | `{accountId, hidden?, contactId?}`                                                    | `DuplicatesView`                                                                                                                      | `GET /mail/accounts/{id}/contact-duplicates`                                    |
| `mail_hide_duplicates`                | `{request: HideDuplicatesRequest}`                                                    | `HideDuplicatesView`                                                                                                                  | `POST /mail/contact-duplicates/hidden`                                          |
| `mail_merge_preview`                  | `{request: MergePreviewRequest}`                                                      | `MergePreviewView`                                                                                                                    | `POST /mail/contact-merges/preview`                                             |
| `mail_merge_contacts`                 | `{request: MergeContactsRequest}`                                                     | `MergeResultView`                                                                                                                     | `POST /mail/contact-merges`                                                     |
| `mail_merge_finish`                   | `{mergeId}`                                                                           | `MergeResultView`                                                                                                                     | `POST /mail/contact-merges/{id}/finish`                                         |
| `mail_merge_undo`                     | `{mergeId}`                                                                           | `MergeUndoView`                                                                                                                       | `POST /mail/contact-merges/{id}/undo`                                           |
| `mail_calendars`                      | `{}`                                                                                  | `CalendarsView`                                                                                                                       | `GET /mail/calendars`                                                           |
| `mail_calendar_sync`                  | `{accountId}`                                                                         | `CalendarSyncView` (after at most 2 s)                                                                                                | `POST /mail/accounts/{id}/calendars/sync`                                       |
| `mail_calendar_sync_status`           | `{accountId}`                                                                         | `CalendarSyncView`                                                                                                                    | `GET /mail/accounts/{id}/calendars/sync`                                        |
| `mail_calendar_set_shown`             | `{calendarId, request: ShownRequest}`                                                 | `CalendarView`                                                                                                                        | `POST /mail/calendars/{id}/shown`                                               |
| `mail_calendar_events`                | `{from, to, timeZone}`                                                                | `EventRangeView`                                                                                                                      | `GET /mail/calendars/events`                                                    |
| `mail_calendar_event`                 | `{eventId}`                                                                           | `EventView`                                                                                                                           | `GET /mail/calendars/events/{id}`                                               |
| `mail_calendar_search`                | `{request: EventSearchRequest}`                                                       | `EventSearchView`                                                                                                                     | `POST /mail/calendars/search`                                                   |
| `mail_calendar_event_editor`          | `{eventId, occurrence?}`                                                              | `EventEditorView`                                                                                                                     | `GET /mail/calendars/events/{id}/editor`                                        |
| `mail_calendar_event_create`          | `{calendarId, request: CreateEventRequest}`                                           | `EventSaveView`                                                                                                                       | `POST /mail/calendars/{id}/events`                                              |
| `mail_calendar_event_update`          | `{eventId, request: UpdateEventRequest}`                                              | `EventSaveView`                                                                                                                       | `PUT /mail/calendars/events/{id}`                                               |
| `mail_calendar_event_delete`          | `{eventId, request: DeleteEventRequest}`                                              | `EventDeleteView`                                                                                                                     | `POST /mail/calendars/events/{id}/delete`                                       |
| `mail_calendar_event_transfer`        | `{eventId, request: TransferEventRequest}`                                            | `EventTransferView`                                                                                                                   | `POST /mail/calendars/events/{id}/transfer`                                     |
| `mail_calendar_event_split`           | `{eventId, request: SplitSeriesRequest}`                                              | `SeriesSplitView`                                                                                                                     | `POST /mail/calendars/events/{id}/split`                                        |
| `mail_calendar_transfers`             | `{}`                                                                                  | `OpenTransfersView`                                                                                                                   | `GET /mail/calendars/transfers`                                                 |
| `mail_calendar_transfer_resolve`      | `{transferId, request: ResolveTransferRequest}`                                       | `TransferResolvedView`                                                                                                                | `POST /mail/calendars/transfers/{transferId}`                                   |
| `mail_calendar_deleted`               | `{}`                                                                                  | `DeletedEventView[]`                                                                                                                  | `GET /mail/calendars/deleted`                                                   |
| `mail_calendar_restore`               | `{request}`                                                                           | `EventRestoreView[]`                                                                                                                  | `POST /mail/calendars/deleted/restore`                                          |
| `mail_calendar_settings`              | `{}`                                                                                  | `CalendarSettingsView`                                                                                                                | `GET /mail/calendar-settings`                                                   |
| `mail_calendar_set_settings`          | `{request: CalendarSettingsView}`                                                     | `CalendarSettingsView`                                                                                                                | `PUT /mail/calendar-settings`                                                   |
| `mail_calendar_reminders`             | `{from, to, timeZone}`                                                                | `ReminderView[]`                                                                                                                      | `GET /mail/calendars/reminders`                                                 |
| `mail_calendar_reminder_state`        | `{request: ReminderStateRequest}`                                                     | `null`                                                                                                                                | `POST /mail/calendars/reminders/state` (204)                                    |
| `mail_calendar_subscribe`             | `{accountId, request: SubscribeRequest}`                                              | `SubscribeView`                                                                                                                       | `POST /mail/accounts/{id}/calendars/subscriptions`                              |
| `mail_calendar_subscription_refresh`  | `{calendarId}`                                                                        | `RefreshView`                                                                                                                         | `POST /mail/calendars/{id}/subscription/refresh`                                |
| `mail_calendar_subscription_update`   | `{calendarId, request: UpdateSubscriptionRequest}`                                    | `CalendarView`                                                                                                                        | `PUT /mail/calendars/{id}/subscription`                                         |
| `mail_calendar_subscription_remove`   | `{calendarId}`                                                                        | `null`                                                                                                                                | `DELETE /mail/calendars/{id}/subscription` (204)                                |
| `mail_calendar_subscription_restore`  | `{calendarId}`                                                                        | `CalendarView`                                                                                                                        | `POST /mail/calendars/{id}/subscription/restore`                                |
| `mail_calendar_subscriptions_removed` | `{}`                                                                                  | `RemovedSubscriptionsView`                                                                                                            | `GET /mail/calendars/subscriptions/removed`                                     |
| `mail_calendar_import_read`           | `{calendarId, fileName?, text}` (the file as text; at most 5 MB + 8 KiB of arguments) | `ImportPreviewView`                                                                                                                   | `POST /mail/calendars/{id}/import` (`text/calendar`, the name in `X-File-Name`) |
| `mail_calendar_import_preview`        | `{token, request: {calendarId}}`                                                      | `ImportPreviewView`                                                                                                                   | `POST /mail/calendars/imports/{token}/preview`                                  |
| `mail_calendar_import_events`         | `{token, request: {calendarId, uids}}`                                                | `ImportAddedView`                                                                                                                     | `POST /mail/calendars/imports/{token}/events`                                   |
| `mail_calendar_import_forget`         | `{token}`                                                                             | `null`                                                                                                                                | `DELETE /mail/calendars/imports/{token}` (204)                                  |
| `mail_calendar_export`                | `{calendarId, request: CalendarExportRequest}`                                        | `{saved, fileName, count, skipped}` (the app's Save dialog writes the file; no dialog when `count` is 0; works offline)               | `POST /mail/calendars/{id}/export`                                              |
| `mail_calendar_event_answer`          | `{eventId, request: EventAnswerRequest}`                                              | `EventAnswerView`                                                                                                                     | `POST /mail/calendars/events/{id}/answer`                                       |
| `mail_message_invitation`             | `{messageId}`                                                                         | `MessageInvitationView`                                                                                                               | `GET /mail/messages/{id}/invitation`                                            |
| `mail_message_invitation_answer`      | `{messageId, request: InvitationAnswerRequest}`                                       | `InvitationActionView`                                                                                                                | `POST /mail/messages/{id}/invitation/answer`                                    |
| `mail_message_invitation_update`      | `{messageId, request: InvitationChangeRequest}`                                       | `InvitationActionView`                                                                                                                | `POST /mail/messages/{id}/invitation/update`                                    |
| `mail_message_invitation_remove`      | `{messageId, request: InvitationChangeRequest}`                                       | `InvitationActionView`                                                                                                                | `POST /mail/messages/{id}/invitation/remove`                                    |
| `mail_save_attachment`                | `{messageId, index}`                                                                  | `{status: "saved" \| "cancelled"}`                                                                                                    | `GET /mail/messages/{id}/attachments/{index}`                                   |
| `mail_pictures`                       | `{messageId}`                                                                         | `PictureListView`                                                                                                                     | `GET /mail/messages/{id}/pictures`                                              |
| `mail_trust_sender`                   | `{messageId}`                                                                         | `TrustedSenderView` (`409 conflict` in Junk or unverified)                                                                            | `POST /mail/messages/{id}/trusted-sender`                                       |
| `mail_trusted_senders`                | `{}`                                                                                  | `TrustedSendersView`                                                                                                                  | `GET /mail/trusted-senders`                                                     |
| `mail_remove_trusted_sender`          | `{senderId}`                                                                          | `null`                                                                                                                                | `DELETE /mail/trusted-senders/{id}` (204)                                       |
| `mail_tags`                           | `{}`                                                                                  | `TagListView`                                                                                                                         | `GET /mail/tags`                                                                |
| `mail_tag_create`                     | `{request: NewTagRequest}`                                                            | `TagListChangeView`                                                                                                                   | `POST /mail/tags`                                                               |
| `mail_tag_change`                     | `{tagId, request: ChangeTagRequest}`                                                  | `TagListChangeView`                                                                                                                   | `PUT /mail/tags/{id}`                                                           |
| `mail_tag_remove`                     | `{tagId}`                                                                             | `TagListChangeView`                                                                                                                   | `POST /mail/tags/{id}/remove`                                                   |
| `mail_tag_restore`                    | `{tagId}`                                                                             | `TagListChangeView`                                                                                                                   | `POST /mail/tags/{id}/restore`                                                  |
| `mail_tag_adopt`                      | `{request: AdoptTagRequest}`                                                          | `TagListChangeView`                                                                                                                   | `POST /mail/tags/adopt`                                                         |
| `mail_tags_common`                    | `{}`                                                                                  | `TagListChangeView`                                                                                                                   | `POST /mail/tags/common`                                                        |
| `mail_tag_mail`                       | `{folderId, request: TagMailRequest}`                                                 | `ActionReportView`                                                                                                                    | `POST /mail/folders/{id}/tags`                                                  |
| `mail_folder_tag_rules`               | `{folderId}`                                                                          | `FolderTagRulesView`                                                                                                                  | `GET /mail/folders/{id}/tag-rules`                                              |
| `mail_tag_conversations`              | `{tagId, offset?, limit?}`                                                            | `SearchPageView`                                                                                                                      | `GET /mail/tags/{id}/conversations`                                             |
| `mail_tag_places`                     | `{tagId}`                                                                             | `TagPlacesView`                                                                                                                       | `GET /mail/tags/{id}/places`                                                    |
| `mail_signatures`                     | `{}`                                                                                  | `SignatureListView`                                                                                                                   | `GET /mail/signatures`                                                          |
| `mail_signature`                      | `{signatureId}`                                                                       | `SignatureFullView`                                                                                                                   | `GET /mail/signatures/{id}`                                                     |
| `mail_signature_create`               | `{request: SignatureRequest}` (at most 1.25 MiB of arguments)                         | `SignatureSavedView`                                                                                                                  | `POST /mail/signatures`                                                         |
| `mail_signature_save`                 | `{signatureId, request: SignatureRequest}`                                            | `SignatureSavedView`                                                                                                                  | `PUT /mail/signatures/{id}`                                                     |
| `mail_signature_remove`               | `{signatureId}`                                                                       | `SignatureChangeView`                                                                                                                 | `POST /mail/signatures/{id}/remove`                                             |
| `mail_signature_restore`              | `{signatureId}`                                                                       | `SignatureChangeView`                                                                                                                 | `POST /mail/signatures/{id}/restore`                                            |
| `mail_signature_defaults`             | `{request: {accountId, newMessages, replies}}`                                        | `SignatureListView`                                                                                                                   | `PUT /mail/signature-defaults`                                                  |
| `mail_signature_settings`             | `{request: {dashLine}}`                                                               | `SignatureSettingsView`                                                                                                               | `PUT /mail/signature-settings`                                                  |
| `mail_templates`                      | `{}`                                                                                  | `TemplateListView`                                                                                                                    | `GET /mail/templates`                                                           |
| `mail_template`                       | `{templateId}`                                                                        | `TemplateView`                                                                                                                        | `GET /mail/templates/{id}`                                                      |
| `mail_template_file`                  | `{templateId, fileId}`                                                                | `TemplateFileContentView` (base64 inside JSON)                                                                                        | `GET /mail/templates/{id}/files/{fileId}`                                       |
| `mail_template_create`                | `{request: TemplateRequest}` (at most 15 MiB of arguments)                            | `TemplateSavedView`                                                                                                                   | `POST /mail/templates`                                                          |
| `mail_template_save`                  | `{templateId, request: TemplateRequest}`                                              | `TemplateSavedView`                                                                                                                   | `PUT /mail/templates/{id}`                                                      |
| `mail_template_remove`                | `{templateId}`                                                                        | `TemplateChangeView`                                                                                                                  | `POST /mail/templates/{id}/remove`                                              |
| `mail_template_restore`               | `{templateId}`                                                                        | `TemplateChangeView`                                                                                                                  | `POST /mail/templates/{id}/restore`                                             |
| `mail_picture_data`                   | `{messageId, index}`                                                                  | `{contentType, data}` (base64; raster pictures only)                                                                                  | `GET /mail/messages/{id}/pictures/{index}`                                      |
| `mail_save_picture`                   | `{messageId, index}`                                                                  | `{status: "saved" \| "cancelled"}`                                                                                                    | `GET /mail/messages/{id}/pictures/{index}`                                      |
| `mail_save_pictures`                  | `{messageId}`                                                                         | `{status, folder?, saved}` (a chosen folder, never a ZIP)                                                                             | `GET /mail/messages/{id}/picture-archive`                                       |
| `mail_save_attachments`               | `{messageId, again?: "same_folder" \| "other_folder"}`                                | `{status: "done" \| "cancelled" \| "stopped" \| "folder_failed", folder?, files: FileView[], retried}` (a chosen folder, never a ZIP) | `GET /mail/messages/{id}/attachment-archive`                                    |
| `mail_save_attachments_progress`      | `{messageId}`                                                                         | `{running, folder?, files}`                                                                                                           | —                                                                               |
| `mail_save_attachments_stop`          | `{messageId}`                                                                         | `{stopping}`                                                                                                                          | —                                                                               |

HTML mail is not a command: the frame loads it from the app's `wemailit-mail` scheme
(see **In the desktop app** under [HTML Mail](#html-mail)); the document with the
pictures Load Images fetched is `/{messageId}-images` on the same scheme (see
[Load Images](#load-images)), followed by `-large` (Show Large Pictures), `-inside`
(Show Pictures Sent Inside) and `-dark` (the dark theme) in that order (see [Pictures In Mail](#pictures-in-mail)).

- **Saving attachments** (`commands/attachments.rs`). `mail_save_attachment` takes
  only the message id and the attachment's `index` from `mail_body`, never a path or a
  file name (unknown fields are refused). It counts the save (60 a minute, `429
rate_limited`), checks the message is the local owner's, takes one of 2 places (`429
mail_busy`), and takes the attachment from the engine (body cache or mail server,
  `BODY.PEEK`, so the message is not marked read; at most
  `max_attachment_download_size`, 40 MiB, `413 message_too_large`; within 30 seconds,
  `504`). Then Rust opens the native Save dialog itself (`rfd`, over the main window,
  starting in the Downloads folder) through the small `SaveDialog` trait, which tests
  replace. The suggested name is the engine's `safe_filename` of the message's name
  (the server's download name), checked once more by `is_windows_safe_name` (not empty,
  at most 120 characters, no control character, no `/ \ : * ? " < > |`, no device
  name such as `CON`, `NUL`, `COM1` or `LPT1` with any extension, no leading or
  trailing dot or space) and cleaned again or replaced by `attachment` if it somehow
  fails. Closing the dialog answers `{status: "cancelled"}`, which is not an error. The
  file is written into a new temporary file (`.wemailit-….part`) in the chosen folder,
  in 64 KiB pieces, at most the engine's limit and within the server's sending deadline
  (60 seconds plus one second per 64 KiB), flushed to disk, then renamed over the chosen
  name; on any failure the temporary file is removed and an existing file of that name
  is left as it was (`500` with a fixed text, or `413`, `504`). Before the rename the
  temporary file is marked as coming from the internet: an NTFS `Zone.Identifier`
  stream with `ZoneId=3` (`mark_from_internet`), which moves with the file, so the
  chosen name never holds an unmarked file and `SmartScreen` and Office's Protected
  View treat it as a download; a volume without streams (FAT32, exFAT) keeps the file unmarked,
  logged at debug level. The write holds an in-flight guard, so closing the window
  does not cut a file off. Only the chosen folder is written to. The file is never
  opened or run. The window has no dialog or file
  system permission; logs carry the command and the error code only.

- **Filters.** `mail_filters` and `mail_save_filters` take `{accountId}` and
  `{accountId, request: {version, rules}}` and return the shapes of the `GET` and `PUT`
  routes (see **Routes** under [Mail Filters](#mail-filters-sieve-and-managesieve)).
  Both count towards one window of 30 a minute (`429 rate_limited`) before the account is
  looked at, and use the same engine service as the server: the account's filter server
  (its mail host on port 4190, or the one set in Server Settings), no path, URL or host
  in any argument. `mail_apply_filter` has its own window of 20 a minute and arguments
  of at most 256 KiB; `apply` holds an action slot. A failure of the filter
  service is `502` or `504 filter_service_failed` with ManageSieve's own wording.
- **Arguments.** Ids are JSON integers (in results they stay strings, as on the
  server). Every argument type refuses unknown fields; a wrong type, a missing field or
  an unknown field is `400 invalid_body`, and the parser's detail is not echoed. An id
  that is zero, negative, unknown or another owner's is `404 not_found`. Arguments are
  at most 64 KiB of JSON, those of `mail_send` at most twice the largest message plus
  1 MiB (`413 payload_too_large`). No command takes a path, URL, host name or SQL. The
  folder of a flag change or move is checked to be the owner's before the request is
  read, and the server's caps from `EngineLimits` apply: at most 1000 ids of each kind
  and `max_action_messages` messages per action, 100 search results per page, 200
  characters and 10 words per search, 100 recipients, 50 attachments of 20 MiB, 25 MiB
  per message. The checks and texts are the server's (`selection`, `prepare` and the
  search checks, ported).
- **Contract.** The argument and result types are defined again in the desktop crate
  (`commands/wire.rs`; it cannot depend on the server crate). `contract_tests.rs`
  reads `api/openapi.json` and checks that every mail command (all but
  `mail_save_attachment`, whose result is not the route's file) maps to one operation;
  serialised results of every command, with every optional field filled and with them
  empty, against the operation's response schema at the server's status (a field
  missing on either side fails); every error the commands build, without `status`,
  against `ApiError` with a status the mail routes list (or 500); and every argument,
  ids turned into strings, against the request body schema and the path and query
  parameters, no more and no fewer. The checker is a port of
  `web/src/api/contract.test.ts`'s.
- **Errors.** A failure rejects `invoke` with `{status, code, message, fields?,
retryAfterSeconds?}`: the server's `ApiError` body with the HTTP status the server
  would have used, and the same codes (`not_found`, `invalid_body`,
  `payload_too_large`, `validation_failed`, `rate_limited`, `sync_in_progress`,
  `mail_busy`, `mail_authentication_failed`, `mail_server_unavailable`,
  `mail_server_timeout`, `message_too_large`, `recipients_refused`,
  `mail_action_refused`, `folder_read_only` (a tag change in a folder the mail server
  opens read-only), `send_outcome_unknown`, `send_sign_in_rejected`, `internal`),
  mapped from engine errors as the server maps them. An engine that did not start
  answers every mail command with `500 internal`.
- **Web client.** `web/src/api/tauri.ts` turns each answer into the same `Reply`
  (status and body) the HTTP client gets, and `ReplyMailClient` in `http.ts` reads
  both, so the texts and decisions (busy, throttled, retry a send with the same key)
  are the same. Only two texts differ: a refused password says the password saved on
  this computer is no longer accepted, instead of asking to sign in again. An id the
  client cannot read is answered `404` without calling the app. A rejection that is
  not a command's error is a 500 for reads and changes, and `ambiguous` for a send.
- **Start.** The UI asks `startup_status` first: an error shows "WeMailIt Could Not
  Start" with the engine's fixed message. Started with at least one account, the mail
  window reads the engine (Sync, reading, search, Flag, Archive, Delete and sending);
  with none, the first run and the sample data as before.
- **Limits.** The server's per-person numbers, against a runaway UI loop: 20 syncs per
  5 minutes, one sync at a time (`409 sync_in_progress`); 20 sent messages per 10
  minutes and 200 recipients per hour, one send at a time (`429 mail_busy`, retry after
  5 s), and a repeat of a recorded send is never refused; 120 searches per minute, 2 at
  once; 120 flag changes and moves per minute (counted before anything is looked at),
  2 at once. A refusal is `429 rate_limited` with `retryAfterSeconds`.
- **Sends survive closing the window.** A send, the saving of its Sent copy, a flag
  change and a move each run in a Tokio task of their own holding an in-flight guard;
  dropping the command (the window closed) does not stop them. Writing a saved
  attachment holds the same guard. Closing the last window asks to exit
  (`RunEvent::ExitRequested`); while work is in flight, `lib.rs` prevents the exit and
  exits once it has finished, at most 2 minutes later, unless a second launch opened
  the window again meanwhile (then it keeps running). The Sent-copy
  outcome is kept in memory by account and idempotency key for an hour, at most
  10 000, as on the server; after a restart `mail_sent_copy` answers `not_found`.
- **Logging.** A failed command logs its name and error code only (`warn` for 5xx,
  `debug` otherwise), never arguments or mail content.
- **Accounts** are added, changed and removed with the account commands below.

### Desktop Account Commands

First Time Setup and Settings → Accounts (`design/mockups/desktop-accounts.html`) add
and manage the local owner's mail accounts through these commands
(`commands/accounts.rs`). They follow the mail commands' rules: one JSON object of
arguments, unknown fields refused (`400 invalid_body`), ids as JSON integers, the
server's error body and codes, a per-command `allow-` permission in `build.rs`,
`capabilities/default.json`, `COMMANDS` and `generate_handler!`. Arguments are at most
16 KiB of JSON.

| Command                     | Arguments                                                                | Result                   | Does                                                                                                                                                                                                                                                                                                                         |
| --------------------------- | ------------------------------------------------------------------------ | ------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `account_list`              | `{}`                                                                     | `AccountView[]`          | The accounts with their servers, last sync and status.                                                                                                                                                                                                                                                                       |
| `account_detect`            | `{email}`                                                                | `{found, imap, smtp}`    | Runs the engine's Detect Settings on `mail.<domain>` (one lookup, addresses vetted and pinned, private addresses allowed, loopback/link-local/metadata never), without signing in; `found` is whether IMAP on 993 with TLS answered.                                                                                         |
| `account_lookup`            | `{email}`                                                                | `{domain, found, tried}` | Looks up the settings the address's domain publishes (`autoconfig.<domain>`, then its web site), without signing in; see [Account Setup From An Email Address](#account-setup-from-an-email-address). A private suggested host is flagged `not_public`, never allowed silently.                                              |
| `account_add`               | `{displayName, email, password, smtpPassword?, imap?, smtp?, username?}` | `AccountView`            | Signs in to the incoming server, then to the outgoing server (nothing is sent); only then adds the account and saves the password(s). `username`: Login Name, for both servers (printable ASCII, at most 256).                                                                                                               |
| `account_add_cancel`        | `{}`                                                                     | `null`                   | Stops the sign-in checks of a running `account_add`, or a running `account_lookup`.                                                                                                                                                                                                                                          |
| `account_change_password`   | `{accountId, password, smtpPassword?}`                                   | `AccountView`            | Signs in to both servers with the new password(s); only then saves them.                                                                                                                                                                                                                                                     |
| `account_remove`            | `{accountId}`                                                            | `null`                   | Removes the account from this computer.                                                                                                                                                                                                                                                                                      |
| `account_set_filter_server` | `{accountId, server: {host, port}                                        | null}`                   | `AccountView` (with `filterServer`)                                                                                                                                                                                                                                                                                          | Server Settings → Filters (ManageSieve): holds the check slot (`mail_busy` while another check or confirmation runs); a new host is first confirmed in a native dialog (declined: `409 conflict`); validated like a mail server endpoint (`server.host`, `server.port`); contacts nothing; keeps the saved password and the downloaded mail. `null`: the IMAP host on 4190. |
| `account_update_servers`    | `{accountId, imap, smtp}`                                                | `{account, mailRemoved}` | Server Settings: a new host name is first confirmed in a native dialog (declined: `409 conflict`, nothing changed); then signs in to the new servers with the saved passwords; only then saves them. A new IMAP host name removes the downloaded mail (`mailRemoved`) and resets the account's filter server to the default. |

`AccountView` is the server's `MailAccountView` (`id`, `email`, `displayName`) plus
`kind` (`mailcow` or `imap`), `imap` and `smtp` (the server's `Endpoint`: `host`,
`port`, `security` `tls` or `starttls`), `lastSyncedAt` (the latest folder sync, Unix
seconds, or null) and `state` (`{status, at}` or null).

- **No server route.** The server adds mail accounts through Mailbox Login and has no
  add, change or remove routes, so these commands have no operation to be checked
  against. They reuse what the server has: its host, domain and email validation
  (`settings.rs`, copied because the desktop crate cannot depend on the server crate),
  its `Endpoint` shape, its error body and codes (plus `409 conflict` for a stopped
  check, a code the API contract already lists) and its 15-second password check
  (`MailOptions::verify_timeout`). `contract_tests.rs` checks the `MailAccountView`
  fields and the endpoints against `api/openapi.json`, and every error these commands
  build against `ApiError`.
- **Validation.** Name required, at most 256 characters on one line; email address as
  the server reads it; password required, at most 1024 characters; both servers or
  neither (without them the Mailcow layout of the address's domain:
  `mail.<domain>`, IMAP 993 TLS, SMTP 587 STARTTLS); a host is a DNS name or an IP
  address (no scheme, path or port), never a cloud metadata address; a port from 1 to
  65535; security `tls` or `starttls` (no unencrypted connections). An address already
  on this computer is `422` on `email` (`duplicate`).
- **Connect policy.** Unlike the server, the desktop engine runs with the permissive
  desktop policy (`ConnectPolicy::desktop()`, it is the person's own computer): host
  names that resolve to private networks are allowed, and so is any port. Cloud
  metadata addresses are still refused. Certificates are always checked.
- **Errors of a check.** A refused password is `422 mail_authentication_failed` on
  `password` (`rejected`). A sending password the outgoing server refused (after the
  incoming server took the mailbox password) is the same code on `smtpPassword`
  (`rejected`). In Server Settings a refused saved password is on `password` (incoming)
  or `smtpPassword` (outgoing) with the code `saved_rejected`; the saved password is
  kept, since a new server refusing it says nothing about the one in use. A connection problem is on `imap.host` (or `smtp.host`, see
  below) with the engine's reason as the code: `name_not_found`, `unreachable`,
  `certificate`, `not_encrypted`, `not_allowed`, `no_answer`, `not_mail_server`
  (`ConnectProblem` in the engine). A server that asks to wait is `502
mail_server_unavailable` on `form` (`try_later`). Texts are fixed, never the mail
  server's words.
- **What is checked.** The engine signs in to IMAP and lists the folders, then signs in
  to the SMTP submission server and quits (`Engine::verify_smtp_login_within`): nothing
  is sent. Only an SMTP `535` is a refused sending password; a `454` or other "try
  later" answer is `try_later`. Server Settings does the same with the saved passwords
  (`OwnerHandle::update_servers`; the sending password is the separate one if saved,
  else the mailbox password). A connection problem while saving (after the checks
  worked) is reported on `smtp.host`. The save waits for a running sync of the account
  at most the check time limit (15 seconds, not the 20-minute sync timeout), because
  the desktop holds its password lock, which every account's password commands share,
  meanwhile; a sync still running then is `busy` ("try again in a moment") and nothing
  changes.
- **Server Settings.** The same IMAP host name (compared without case or a trailing
  dot) counts as the same server: changing only the port or security, or only the
  outgoing server, keeps the downloaded mail. A new IMAP host replaces the account's
  folders and downloaded mail with the new server's folder list, in one store
  transaction, only after both checks worked; the mail is downloaded again on the next
  Sync. The web client asks first ("Changing The Incoming Server Removes Downloaded Mail
  For This Account"). A failed check changes nothing.
- **New server confirmation.** The saved passwords would be sent to whatever server
  the arguments name, and the window's content is not trusted. So when the IMAP or
  SMTP host name differs from the saved one (`HostChange::between`, the same
  comparison), Rust asks first in a native warning dialog over the main window, before
  any connection: "Sign In To A New Mail Server?", naming the account and, for each
  server that changes, the saved host and the new host, each on a line of its own,
  with Cancel and Sign In buttons (`NativeServerConfirm`, `rfd` with
  `common-controls-v6` so the buttons carry these labels). Cancel is the first button,
  so it is the default and Enter declines; any answer but Sign In (closing the dialog
  too) declines. Declined is
  `409 conflict` ("WeMailIt did not sign in to the new server. Nothing was changed.").
  A port or security change on the same hosts asks nothing. A new host longer than
  100 characters is refused before any dialog (`422`, `too_long` on `imap.host` or
  `smtp.host`), so the dialog always shows hosts whole. The page cannot answer
  the dialog: it is a Windows dialog, not part of the web content. Tests replace it
  through the `ServerConfirm` trait.
- **Passwords.** They travel only in the arguments of `account_add` and
  `account_change_password`, are held as `Secret` (wiped when dropped, `[redacted]`
  when printed) and go to the engine, which writes them to Windows Credential Manager.
  No result and no error contains one, and nothing logs one. Not every copy is wiped:
  Tauri lends a command only a reference to the IPC body, so the arguments are parsed
  from a clone and Tauri's own copy of the JSON (and the webview's) is freed without
  wiping; the size check reads the borrowed body without making another copy. The web client passes them
  straight to the command and clears them from its state as soon as the call settles
  (also when it fails). `smtpPassword` absent or null removes a separate sending
  password saved before (`account_change_password`) or saves none (`account_add`).
  `account_update_servers` takes no password: it uses the saved ones.
- **Removing** deletes the account's saved passwords from Credential Manager first (the
  store checks that each delete worked) and only then the account and its downloaded
  mail from `mail.db`. If a password cannot be deleted, nothing is removed and the
  command fails. Nothing on the mail server is touched. A sync of the account that is
  running is stopped by the engine. Removing counts as an account check (the limit
  below) and holds the password lock, so it cannot interleave with a password change or
  a sync's password removal.
- **A half-finished add.** If the sending password cannot be saved after the account
  was added, the add removes the account again. If that removal fails too, the command
  answers `500 internal` with "The sending password could not be saved, and the
  account may still be listed. Remove it in Settings, then add it again." (logged as
  `account_add` with the code only).
- **Status** (`connected`, `password_needed`, `cannot_connect`) is what the last
  sync, add, password change or Server Settings check found. The engine keeps it with
  the account in `mail.db` (`OwnerHandle::record_sync_outcome`, migration 7), so it
  survives a restart; an account never synced or checked has none.
- **A refused saved password is removed only when the server says so plainly.** When a
  sync's IMAP sign-in is answered `NO [AUTHENTICATIONFAILED]` (RFC 5530; the engine's
  `Error::CredentialsRefused`, carried to the desktop as `MailError::auth =
CredentialsRefused`, which is never serialised), the desktop removes the saved IMAP
  password (`OwnerHandle::remove_password`, the store's checked delete) and records
  Password Needed, so WeMailIt does not keep trying it and lock the mailbox. A bare
  `NO`, `NO [ALERT]` or other refusal records Password Needed but keeps the password
  (such answers are also used for a locked or disabled mailbox). No password saved
  (`MissingSecret`) records Password Needed and removes nothing. A timeout, a network
  error or a "try later" answer never removes it. A password saved while that sync ran
  is never removed by it: the sync reads the per-account counter under the password
  lock when it starts; password changes, Server Settings and Remove hold that lock for
  their whole run and bump the counter before and after saving; and the removal takes
  the lock and compares the counter, so the outcome of an older sync, or of one that
  started during a check, counts for nothing. Refused sends, body downloads and Server
  Settings checks remove nothing.
- **Limits.** Add, detect, change password, Server Settings and Remove count as account checks: 20 per
  15 minutes (`429 rate_limited`; the server's sign-in budget is 20 checks, one more
  every 3 minutes), on top of the engine's own limit on adding accounts (5 checks, then
  one more each minute) and its cap of 20 accounts. One check runs at a time
  (`429 mail_busy`). Each check times out after 15 seconds.
- **Cancel.** `account_add_cancel` stops `account_add` while it is signing in; the add
  then fails with `409 conflict` and nothing is saved. Once the sign-in worked the add
  finishes; it runs in a task of its own, as do changing a password and removing, so
  closing the window does not cut them off.
- **Logging.** A failed command logs its name and error code only.
- **Web client.** `web/src/api/tauriAccounts.ts` (`TauriAccountsClient`, part of
  `DesktopHost`) calls the commands and turns their errors into `AccountError` with the
  fields. The screens are in `web/src/accounts/` (`ServerSettingsDialog.tsx` for
  Server Settings). In the mail window `AppShell` reads `account_list` again after every
  sync; an account with `password_needed` turns the sync chip into "Password Needed"
  with a notice (Change Password over the mail window, Sync Again). A desktop sync skips
  an account whose saved password is refused and syncs the others.
- **Background sync.** `commands/mail.rs` runs the engine's scheduler (see
  [Background Sync Scheduler](#background-sync-scheduler)) with `DesktopSync`, which
  holds the `MailHost` weakly. `setup` starts it (`background_sync_config()`: every
  `BACKGROUND_SYNC_INTERVAL`, 5 minutes, accounts read again every
  `BACKGROUND_REFRESH`, 15 s, an account's first sync 10–40 s after it is first seen:
  10–40 s after start, 10–55 s after it is added; one sync at a time). Every account
  takes part except one whose recorded outcome is `password_needed`; the password epoch
  is the credential token, so Change Password brings a parked account back, and so does
  a Sync that works (it records a new outcome, so the account turns ready again, which
  unparks it, and it is reported to the schedule with `ManualSyncs::synced`). The one
  sync slot is a `SyncSlots<(), Shared>` (`Shared` carries the result and the password
  epoch the background sync started at). A background sync reads the epoch first
  (under the password lock, before it holds the slot), then takes it
  (`begin_background`; taken: `Busy`), runs `sync_account_in_background` inside
  `until_give_way`, and records with `after_sync(.., SyncMode::Background)` in a task
  of its own awaited inside `until_give_way` (so waiting for the password lock never
  keeps a pressed Sync waiting; it counts in `in_flight`, so `wind_down` waits for it,
  and holds the host only as a `Weak`), which never records Cannot Connect and never removes
  a password (`to_record`: a refusal records Password Needed and parks the account;
  only a pressed or joined Sync removes it). A `mail_sync_account` goes through
  `sync_pressed`: of the same account it joins (and records the joined result as its
  own with `after_sync(.., SyncMode::Manual)` at the background sync's epoch, so a
  password changed meanwhile makes it count for nothing); of another account it makes
  the background sync give way and runs (`run_account_sync`); a joined sync that gave
  way or was stopped lets it press again and run itself (at most `MAX_JOINS` joins,
  then `sync_in_progress`). A `mail_sync_account` of another account still running is
  waited for (at most `MAX_WAITING_PRESSES` waiting, `QUEUE_WAIT` each); one of the
  same account answers `sync_in_progress`, as do those past that cap or wait (and the
  `GIVE_WAY_WAIT` / `MAX_JOINS` cases). The exit hold (`hold_exit` in `lib.rs`) calls
  `MailHost::wind_down`: background sync stops first (at most `BACKGROUND_STOP_WAIT`,
  10 s), then sends and mail changes are waited for; if the window was opened again
  meanwhile it starts background sync again. Tests (`tests/account_commands.rs`,
  `background_sync_*` and the tests after them, against the fake IMAP server, waits
  polled up to 60 s): new mail arrives without Sync (a one-second interval); with a
  one-hour interval and the first sync at once, a Sync joining a held background sync
  (released once `joined_background_syncs` shows the join; no login of its own) and a
  Sync of another account making it give way; a refused password removed and not
  tried again until Change Password; a plain `NO` parking an account (password kept)
  until a pressed Sync works; nothing after stop; `wind_down` ending a held background
  sync; an account showing Password Needed after a restart left alone until a Sync
  works. `to_record` has a unit test (Cannot Connect only from a pressed Sync).
- **Not available yet.** Changing the name an account sends as.

### Desktop Server Link

Linking the app to a WeMailIt server ([the contract](desktop-link.md), [the user
guide](desktop-server-link.md)). Standalone stays the default; once linked only the
server unlinks (no unlink command exists).

| Module                                  | What it does                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| --------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `crates/wemailit-core/src/link_http.rs` | `parse_server_address` (an origin only: `https://host[:port]`; no credentials, path, query, fragment or other scheme; `http` to `localhost`/`127.0.0.1`/`::1` only when the caller allows it) and `LinkHttp::post_json`: one JSON `POST` with the engine's connect policy (`ConnectPolicy::desktop()`, every resolved address vetted with `check_connect`) and TLS cache (certificate checks always on), no redirects, 64 KB answers, a 10 s connect and 30 s request limit. The bearer header is marked sensitive. No new dependency. |
| `server_link/mod.rs`                    | `LinkHost`: open (the file, the seal and the token decided together in `decide`), check in, the state for the page, the offline count, and `MailHost::set_locked`. One writer: `commit` changes the state, sets the mail lock and saves under the `saving` lock (taken before `live`), then tells the window (`LinkEvents`). `run` checks in at start and every `checkInSeconds`, and ticks every minute.                                                                                                                              |
| `server_link/flow.rs`                   | Linking and Sign In Again: the native confirmation (`NativeLinkConfirm`, an rfd dialog naming the host) before any request, pacing (`Pace`, as `open_outside`), one poll task per request counting `expiresInSeconds` on the monotonic clock, the idempotent `link_wait` (a `watch` channel keeps the last result), and `finish`, which claims the request and links only if it is still current.                                                                                                                                      |
| `server_link/saved.rs`                  | `server-link.json` in the data folder (server, person, dates, verdict, offline count and checkpoint; never a token): sealed with HMAC-SHA256 (`ring`), bounded when read, written to a unique temporary file and renamed. The `SealState` (epoch, the `Guard`: server, verdict, offline count, limit, lost link; or the server that unlinked) is kept in the secret store with the key; the guard anchors the link and the stricter of file and guard wins.                                                                            |
| `server_link/clock.rs`                  | `Clock`: a monotonic clock and the wall clock; `TestClock` for tests.                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| `server_link/tests.rs`                  | The tests below, against a fake server in the test.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `server_link/account_pages.rs`          | Open In Your Browser: `AccountPage` (`mailAccounts`, `signInMethods`; the whole allow-list, each with its fixed path), `page_address` (the saved origin joined with that path, refused unless the result is exactly that origin and path), `openable_address` (also `links::server_page_allowed`; a refusal is `409` with no address), and `LinkHost::open_account_page` (linked and not locked only, paced with the other link commands, then `Browser::open_and_wait` on a blocking thread for at most `OPEN_WAIT`, 5 s).            |
| `commands/link.rs`                      | The nine `link_*` commands (one permission each in `capabilities/default.json` and `build.rs`).                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `secrets.rs`                            | `DeviceTokenStore`: the device token in Credential Manager, target `WeMailIt/<store id>/device-link`, blob `{"v":1,"server","token"}`, and the seal `WeMailIt/<store id>/device-link-seal`, blob `{"v":1,"key","guard"}`, under the same process-wide lock as the mail passwords; `MemoryDeviceTokenStore` for tests.                                                                                                                                                                                                                  |

- **Who decides http.** `LinkConfig::app` allows plain `http` to loopback only when
  `cfg!(debug_assertions)`; release builds use https only. Opening the server's page
  goes through `links::open_server_page` with the same rule, and only for a page on the
  linked server.
- **The token never leaves Rust and the secret store.** Commands return
  `LinkStateView` / `PendingView` (server, person, dates, lock reason, the code to
  show); the poll token stays in memory. Logging names a command and an error code
  only. `the_whole_link_flow_keeps_the_token_only_in_the_secret_store` scans every file
  in the data folder and the views for the token.
- **The lock.** `MailHost` has a `locked` flag. `mail::dispatch`, `accounts::dispatch`,
  `attachments::dispatch` and `MailHost::engine` (so the HTML frame scheme and
  background sync too) call `check_unlocked` first and answer `403 forbidden` ("This
  app is locked…"). `MailHost::account_count` reads the count for the check-in without
  the gate. The link commands are not gated. Test:
  `every_mail_contacts_calendar_and_account_command_is_refused_while_locked` calls every
  name in `MAIL_COMMANDS`, `ACCOUNT_COMMANDS` and the attachment commands and the
  frame.
- **The clock.** `offline::tick_seconds(mono, wall) = max(mono, max(wall, 0))` per
  tick, saved with a wall-clock checkpoint; at start the time since the checkpoint is
  added only when positive. Tests: `offline_warning_then_lock_until_a_check_in_succeeds`,
  `setting_the_clock_back_never_unlocks`, `a_computer_that_slept_counts_the_wall_clock`.
- **Answers.** `200` applies `status` (bounded times: check-in 1 minute to 1 hour,
  limit 1 hour to 90 days; texts cut); a `401 unauthenticated` body, or a file
  without its token, locks as `unknown_to_server` and only `link_start` to the same
  server is allowed, except that a saved `administrator` or `person_blocked` lock is
  kept (with `linkLost`, no Link Again); `429` is retried after `Retry-After` and
  counts as not reached; `unlinked` is recorded in the seal entry first, then the file,
  then the token is deleted (a token left by a crash is deleted at the next start only
  when the seal entry records the unlink for its server). A token without its file, a
  file that fails its seal or carries another epoch, or a secret store that cannot be
  read comes back linked and locked (`check_needed`) until a check-in. An answer for a
  replaced token (`link_gen`) is ignored.
- **The seal state.** The seal entry's `guard` is a `SealState` (`saved.rs`):
  `epoch`, `link` (the `Guard`) and `unlinked` (the server that unlinked the app). The
  epoch goes up on every link and unlink (and when an old unlink is cleared before a
  new token is stored); `write` saves the seal first when the epoch changed. The file
  is believed only when sealed and of the seal's epoch; a guard always names the
  link's server, whatever the file says, and `merge_into` keeps the stricter of the
  two (the guard's verdict at equal rank). An unparsable entry is unreadable: every
  start is `check_needed`, and `repair_seal` writes a new key after an `active`
  check-in. `proven_server` (believed file, guard, matching or recovered token, a
  `401`, an active check-in, a finished link) decides whether a lost token may offer
  Link Again. Tests: `a_token_deleted_and_the_server_edited_stays_locked`,
  `a_sealed_file_from_an_earlier_unlink_put_back_stays_locked`,
  `equal_locks_take_the_seal_entrys_verdict`,
  `a_seal_entry_that_cannot_be_read_is_renewed_by_an_active_check_in`.
- **Saving and pacing.** `tick` saves the offline count once a minute of it and
  `commit` when the lock changes, so `link_state` never writes
  (`asking_for_the_state_does_not_write_the_file_each_time`); `link_check_now` goes
  through `check_now`, paced like `link_start`. One native confirmation at a time
  (`409`), 5 s after a Cancel (`429`), hosts up to 253 characters
  (`one_confirmation_at_a_time_and_a_pause_after_a_decline`); `finish` of a replaced
  request leaves the new one alone.
- **Platform.** `platform_name` sends the Windows major version only (`Windows 11`
  from build 22000, `Windows 10`, `Windows Server`), read with `windows-version`.
- **Errors.** `403 forbidden` for every gated command while locked (listed in
  `commands/contract_tests.rs`); `502 server_unreachable` (desktop only, link commands
  only) when the server cannot be reached or did not answer like a WeMailIt server;
  `409 conflict` for starting while linked or Sign In Again when not asked.
- **Web.** `web/src/api/tauriLink.ts` (client and parsing), `web/src/link/`
  (`DesktopLinkGate`: polls `link_state` every 30 s and at once on the
  `wemailit-link-changed` DOM event, shows the lock screen while locked and keeps an
  open mail window mounted behind it, hidden and inert; `useCoverOutside` hides and
  makes inert every other child of `document.body` (portaled sheets, dialogs, notes)
  while locked, the app's toast renders inside the gate, and `Reminders` neither polls,
  sounds nor notifies while locked; `LinkStatusItem`: the offline
  countdown in the status bar; `ServerLinkPage`: Settings → WeMailIt Server, its body
  `ServerLinkFlow` also used `inSetup` by First Time Setup step 3
  (`setup/desktop/DesktopSetup.tsx`: the address field with Check Server instead of the
  Not Linked card, no form of its own inside the setup's form, Cancel instead of Back on
  the warning; the step reads the gate's state through `useLinkState`);
  `fakeLink.ts` for tests, with the app's one-result-for-every-waiter rule).
  `web/src/api/desktopLinkWire.json` holds example views: the Rust test
  `the_link_views_match_what_the_web_client_reads` builds them with the real `LinkHost`
  (fields that depend on the moment are patched to the fixture's values) and compares,
  and `web/src/link/link.test.tsx` parses each with the real client.
- **A waiting request in the web code.** `ServerLinkFlow` tells the gate about a request it
  started (`pending`), and a `pending` in the state always shows its code instead of the
  address or the Not Linked card, so leaving the page or setup step and coming back shows
  the code again and a second link cannot be started. In setup, Use On This Computer Only
  and Skip This Step cancel a waiting request with `link_cancel` first (as Cancel under the
  code does), and are disabled while Link And Sign In waits for the app (`onStarting`: its
  native confirmation window may be open) or while the cancel runs.
- **Mail Accounts and Sign-In Methods stay on the server**
  (`design/mockups/desktop-open-in-browser.html`, D1–D8). The device token is accepted only
  on the `/device/` routes and those pages need a WeMailIt session, so the app shows nothing
  of them; Settings → WeMailIt Server has a **Your WeMailIt Account** card
  (`web/src/link/AccountPagesCard.tsx`, under the Linked card, only while linked and not
  locked, not in First Time Setup) whose two **Open In Your Browser** buttons call
  `link_open_account_page {page}`. The page passes only `mailAccounts` or `signInMethods`
  (`deny_unknown_fields`: an address or extra field is `400`); the address is the saved
  origin plus `/settings/mail-accounts` or `/settings/sign-in-methods`; nothing is sent to
  the server. The answer `{page, address, opened}` is the system's real result:
  `links::open_server_page_and_wait` runs `open::that_detached` (on Windows
  `ShellExecuteExW` through `open`'s `shellexecute-on-windows`) and waits for it, through
  `open_server_page_with` so tests pass a fake opener (`Browser::open_and_wait`; no test
  opens a real browser). `opened: false` shows the address as selectable text with Copy
  Address and Try Again; the box stays while Try Again waits, and an error then is shown in
  it. The address must also pass `links::server_page_allowed` before anything is opened
  (`account_pages::openable_address`): if it does not, the command answers `409` with no
  address, so a refused address is never offered for copying. The wait is limited to
  `account_pages::OPEN_WAIT` (5 s, `tokio::time::timeout`; `Browser::answer_within`, so
  a test fake can block): a system dialog that holds `ShellExecuteExW` shows as
  `opened: false` with the address, and the held call ends on its own thread. Not verified
  on a real machine: what Windows does with no program for `https` (the `open` crate does
  not set `SEE_MASK_FLAG_NO_UI`, so Windows may show its "How do you want to open this?"
  chooser instead of failing; the result then depends on that window). Tests:
  `open_in_your_browser_*` in `server_link/tests.rs`,
  `account_pages.rs`'s own, `a_server_page_reports_what_the_opener_answered` in `links.rs`,
  and `web/src/link/AccountPagesCard.test.tsx`.
- **The pages' own addresses (web).** `/settings/mail-accounts` and
  `/settings/sign-in-methods` open that page once signed in, by password, two-step or
  single sign-on (`web/src/settings/returnPage.ts`). The target is a page name from an exact
  match of `location.pathname` against a fixed `Map` (no `//host`, encoded, relative or
  absolute forms; anything else opens the mail window as before; a query or fragment is not
  part of the path, so it is ignored and the page opens). For single sign-on's round trip
  the name is kept in `sessionStorage` (`wemailit.returnPage`, `{page, at}`, 30 minutes),
  checked against the same list when read, and removed once the page opened. It is taken
  with `takeReturnPage` at the moment of the sign-in (read again, so its age counts; the
  copy in memory expires too) and forgotten by a sign-out, being signed out, or `recheck`
  (a new start of the sign-in), so it belongs to the sign-in it was asked for. The
  server is unchanged: its single sign-on callback still returns to `/` (or the self-link's
  `/settings/sign-in-methods?sso=…`), and the client never navigates anywhere from a return.
  Tests: `web/src/settings/returnPage.test.tsx` (every hostile path and kept value).
- **Run the tests:** `cargo test -p wemailit-desktop server_link` and, in `web/`,
  `npx vitest run src/link src/setup/desktop src/settings/returnPage.test.tsx`.

## Checks

These are the same checks CI runs. CI also builds the Windows desktop app and the
server image, and makes releases from the default branch: see [Releases](releases.md).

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

`crates/wemailit-core` is the engine. Front-ends hold an `Engine` and run every mail
operation through the owner-scoped `OwnerHandle` from `engine.for_owner(owner)`
(see [Owners](#owners)); every operation is `async`, returns plain `Serialize` types
from `model.rs`, and fails with the client-safe `MailError` (see
[Client Errors](#client-errors)).

| Module                                           | What it does                                                                                                                                                                                                                                                                    |
| ------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `engine.rs`                                      | `Engine` and `OwnerHandle`: accounts, folders, sync, conversations, bodies, sending, mail actions (`engine/actions.rs`); fairness limits; idempotent sending. Runs SQLite work on Tokio's blocking pool.                                                                        |
| `owner.rs`                                       | `OwnerId`, the tenant an account belongs to.                                                                                                                                                                                                                                    |
| `background.rs`, `background_tests.rs`           | The background sync scheduler both hosts run (see [Background Sync Scheduler](#background-sync-scheduler)) and its fake-clock tests.                                                                                                                                            |
| `net.rs`                                         | `ConnectPolicy` and the dialer every IMAP/SMTP connection goes through; connection limits.                                                                                                                                                                                      |
| `error.rs`                                       | Internal `Error` (for logs) and client-safe `MailError` / `ErrorCode`.                                                                                                                                                                                                          |
| `config.rs`                                      | `AccountConfig`: how to reach the servers, IMAP and SMTP (no credentials).                                                                                                                                                                                                      |
| `model.rs`                                       | Returned data: `Folder`, `ConversationSummary`, `MessageSummary`, `MessageBody`, sync reports, `SendReport` …                                                                                                                                                                   |
| `compose/`                                       | `Draft` → RFC 5322 / MIME message: `Message-ID`, `Date`, threading headers, `multipart/alternative` and `/mixed`, RFC 2047 / 2231 encoding, quoted-printable / base64, header-injection checks, Bcc only in the envelope and the Sent copy. `encode.rs` holds the encoders.     |
| `smtp/client.rs`                                 | SMTP submission: implicit TLS / STARTTLS, `EHLO` extensions, `AUTH PLAIN` / `LOGIN`, `MAIL FROM` (`SIZE`, `BODY=8BITMIME`, `SMTPUTF8`), `RCPT TO` with per-recipient results, `DATA` with dot-stuffing.                                                                         |
| `tls.rs`                                         | rustls (`ring`) with `rustls-platform-verifier` (OS trust store), shared by IMAP and SMTP.                                                                                                                                                                                      |
| `secret.rs`                                      | `Secret` (zeroized on drop, `[redacted]` in `Debug`/`Display`), `SecretStore` trait, `MemorySecretStore`.                                                                                                                                                                       |
| `store/`                                         | The store, on SQLite (bundled) through the adapter crate `wemailit-sql` (see "Testing With PostgreSQL"). All SQL lives here. `actions.rs` finds the messages of a mail action and applies a confirmed move. `migrations.rs` holds versioned migrations (`PRAGMA user_version`). |
| `imap/conn.rs`                                   | IMAP framing: responses with literals, tagged commands, literals in commands. Parsing by `imap-proto`.                                                                                                                                                                          |
| `imap/session.rs`                                | Connect (TLS / STARTTLS), capabilities, login, `LIST` + SPECIAL-USE, `SELECT`/`EXAMINE` + CONDSTORE, `ENABLE QRESYNC`, `UID SEARCH`, `UID FETCH`, `APPEND`.                                                                                                                     |
| `sync.rs`                                        | Folder sync algorithm (QRESYNC → CONDSTORE → full-flag fallback; UIDVALIDITY reset; expunge detection). The module docs describe each step.                                                                                                                                     |
| `thread.rs`                                      | Threading rules: References/In-Reply-To with matching subject, subject fallback with shared participant, Junk/Trash scopes, reference caps.                                                                                                                                     |
| `mime.rs`                                        | Bodies, attachments, charsets, snippets and RFC 2047 headers via `mail-parser`.                                                                                                                                                                                                 |
| `imap/fake.rs`, `tests.rs`                       | Test-only fake IMAP server and engine tests against it.                                                                                                                                                                                                                         |
| `smtp/fake.rs`, `smtp/tests.rs`, `send_tests.rs` | Test-only fake SMTP server (also behind `test-support`, as `testing::FakeSmtp`); SMTP client tests; engine send tests (fake SMTP + fake IMAP).                                                                                                                                  |
| `live_tests.rs`                                  | Tests against a real server (skipped unless configured, see below).                                                                                                                                                                                                             |
| `owner_tests.rs`                                 | Multi-user tests: cross-owner refusal for every operation, fairness limits, the connect policy.                                                                                                                                                                                 |
| `action_tests.rs`                                | Mail action tests against the fake IMAP server (see [Mail Actions](#mail-actions)).                                                                                                                                                                                             |

Engine API (all `async` except construction):

- `Engine::new()` (ephemeral: in-memory store and secrets, default limits, `server`
  connect policy) or `Engine::open(EngineOptions::new(store, secrets))` (SQLite file +
  a `SecretStore`). `EngineOptions::limits` is an `EngineLimits` (see
  [Resource Limits](#resource-limits)) and `EngineOptions::policy` a `ConnectPolicy`
  (see [Connect Policy](#connect-policy)); both structs are `#[non_exhaustive]`: start
  from `new` / `default` and set fields.
- `engine.for_owner(owner) -> OwnerHandle`; the operations below are methods of the
  handle:
- `add_account(config, password)` (logs in to verify, stores account and folder list),
  `accounts()`, `set_password(..)`, `remove_account(..)` (local data and all secrets of
  the account; nothing on the server).
- `list_folders(account)`, `sync_account(account)`, `sync_folder(folder)`.
- `search(SearchQuery { text, account, folder, paging })` (see
  [Resource Limits](#resource-limits), search index).
- `search_server(ServerSearch)`: the same kind of search on the account's IMAP
  server, for mail that is not downloaded; engine only for now (see
  [Searching On The Mail Server](#searching-on-the-mail-server-engine-only)).
- `list_conversations(folder, Paging)`, `conversation(id)`, `message(id)`,
  `fetch_body(message)`, `fetch_attachment(message, index) -> AttachmentContent`
  (transfer-decoded bytes plus the sender's file name and type, both untrusted; the
  `index` is the attachment's position in `MessageBody::attachments`).
- `send_message(account, Draft, Option<IdempotencyKey>) -> SendOutcome { report,
sent_copy, replayed }`: compose, submit over SMTP and return; then, in the
  background, `APPEND` to the Sent folder with `\Seen` and sync that folder.
  `sent_copy.outcome().await` resolves to the `SentCopy`. See
  [Idempotent Sending](#idempotent-sending).
  `set_smtp_password(account, Option<Secret>)` sets a separate SMTP password (default:
  the IMAP password).
- `set_flags`, `mark_read_on_open`, `move_messages`, `archive`, `move_to_trash`,
  `mark_junk`, `mark_not_junk`: see [Mail Actions](#mail-actions). Nothing deletes mail
  permanently.
- `Engine::store_id()` and `OwnerHandle::store_id()`: the store's own random id, 32
  lowercase hex characters (128 bits from the operating system's random source, via
  rustls' `ring` provider), made once by the store migrations and kept in the `meta`
  table (store migration 6, `key`/`value`, key `store_id`) for the life of the
  database file. An in-memory store gets a fresh one at every open. It names this
  database, for example to key secrets that belong to it, and says nothing about its
  contents. Opening the store reads it once and caches it (`Db::open_store`).
  `store/tests.rs` (`migration_6_gives_every_database_a_lasting_random_id`) upgrades a
  version 5 database and checks the id is stable on reopen and differs per database;
  `engine.rs` (`store_id_identifies_the_store`) checks the engine and owner handles.

Account lifecycle: ids (accounts, folders, messages, conversations) are never reused
(`AUTOINCREMENT`, store migration 2). Every operation on an account holds the
account's lifecycle lock shared and re-reads the account under it; syncs and the Sent
copy also hold its sync lock (a second sync of the account is refused as `busy`
instead of queuing; the Sent copy waits). `remove_account` first signals removal, which ends the
account's running and queued operations (`NotFound`), takes the lock exclusively,
deletes the secrets (`SecretStore::delete_account`, one operation) and then the data.
`add_account` deletes any secrets left under the new id before storing the password.
A downloaded body is only stored if the message still has the same folder, UID and
`UIDVALIDITY`. An SMTP submission in progress is not interrupted; removal waits for
it.

`send_message` outcomes:

| Result                                                                                                                                                                                                                                                                                | Meaning                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `Ok(SendOutcome)`                                                                                                                                                                                                                                                                     | Accepted for at least one recipient. `report.rejected` lists refused recipients (code + short sanitised reason); `report.message_id` is the new `Message-ID`. The `SendOutcome` is returned without waiting for the account's sync lock (a stalled sync cannot delay it). `sent_copy.outcome()` later gives `Saved { folder_id, message_id }`, `NoSentFolder`, `Failed { error }` (a `MailError`) or, for a replay, `Unknown`; dropping the handle does not cancel the save. A failed Sent copy is **not** an error: the message went out and must not be resent. |
| `Err` with code `invalid_input` / `too_large` (draft checks against the `EngineLimits`, before anything is contacted), `not_found`, `authentication_failed`, `connection_failed`, `server_rejected` (also when every recipient was refused: `MailError::rejected`), `busy`, `timeout` | Nothing was sent.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `Err` with code `outcome_unknown`                                                                                                                                                                                                                                                     | The connection failed after the complete message was transmitted, before the server confirmed it (or an earlier send with the same key was interrupted). It may have been sent; do not resend automatically.                                                                                                                                                                                                                                                                                                                                                      |

Security rules the engine follows, and reviews should check:

- Passwords are `Secret`s. They never go into SQLite, logs, error messages or `Debug`
  output (tests assert this). IMAP and SMTP commands are traced by name only, and
  command buffers holding credentials are zeroized.
- TLS always verifies the certificate and host name against the OS trust store. There
  is no option to skip verification. STARTTLS is mandatory when configured (IMAP and
  SMTP); a server that does not offer it, or refuses it, is refused before
  credentials are sent, and data the server sends ahead of the TLS handshake is
  rejected. SMTP capabilities from before STARTTLS are discarded.
- `TransportSecurity::None` (plain TCP) is refused for IMAP and SMTP, also in
  `add_account`. Only test builds (`#[cfg(test)]`) can enable it, for the fake servers
  and local test servers. The SMTP client additionally refuses to authenticate on a
  connection without TLS outside test builds.
- `MessageBody::html` is the sender's HTML, **unsanitised**; it is never sent to a
  client. HTML is shown only through `render_html` (the sanitiser in `html.rs`, see
  [HTML Mail](#html-mail)). `Draft::html` is sent as given.
- Outgoing messages: every header value, display name, address and attachment file name
  is checked for CR, LF, NUL and other control characters (header injection); attachment
  content types must be a bare `type/subtype`. Bcc addresses are never in the
  transmitted headers. Attachment file names have `/` and `\` replaced.
- The `EHLO` name is the fixed literal `[127.0.0.1]`: it reveals neither the host name
  nor the (often private) local address of the deployment.
- Every IMAP and SMTP connection is made under the [connect policy](#connect-policy),
  and every id from a client is looked up within its [owner](#owners).
- Everything an IMAP server sends is untrusted (one engine serves many users in the
  server). Responses are bounded by the limits below; anything that cannot be parsed
  fails the command rather than being skipped, and sync state only advances on
  complete results.
- Threading never mixes Junk, Trash and other folders (`thread::ThreadScope`), and
  list views only aggregate messages of the listed folder's scope.

### Owners

Every account belongs to one `OwnerId` (1–128 ASCII letters, digits, `.`, `_`, `:`,
`-`). The host supplies it and the engine trusts it: the server passes the signed-in
user (for example `user:42`), the desktop app `OwnerId::local()` (the value `local` is
reserved for it; store migration 3 gave every existing account this owner).

- `OwnerHandle` is the only public way to reach accounts, folders, conversations,
  messages, bodies, sync and sending. The global-id entry points of `Engine` are gone;
  the internal `Scope` behind the handle is crate-private.
- Ownership is enforced in the SQL: every lookup by a client id joins `accounts` and
  constrains `owner`. An id of another owner and an id that does not exist give the
  same `not_found` error, from the same single query, before any gate, lock, secret
  or connection is touched (so no partial work and the same timing class).
- A reply/forward link (`DraftLink`) must name a message of the same owner and
  account; the Sent copy is stored only in the sending account's Sent folder.
- `owner_tests.rs` enumerates every operation through a macro-generated `Operation`
  list and matches on it exhaustively: a new `OwnerHandle` method does not compile
  until the cross-owner test covers it.
- `OwnerHandle::restricted_to_imap(fingerprint)` narrows a handle to the owner's
  accounts whose IMAP endpoint has that `ServerEndpoint::fingerprint()`
  (`security://host:port`, host lowercased without a trailing dot). Other accounts
  answer `not_found` exactly like missing ids, on every operation, including cached
  bodies; `add_account` at another IMAP server is refused (`invalid_input`, field
  `imap`). The server gives a Mailbox Login session a handle restricted to the server
  that checked its password (see [Sign-In](sign-in.md#whose-mail-a-session-opens)).

### Connect Policy

`EngineOptions::policy` applies to every connection: adding an account (IMAP login,
and the SMTP host is vetted without connecting), sync, body download, sending and
the Sent copy.

1. The port is checked first (no DNS lookup for a refused port).
2. The host is resolved once; **every** address is vetted. One refused address
   refuses the host, so a name with mixed public and private addresses is refused.
3. The engine connects to a vetted address itself (never to the name again, so DNS
   rebinding cannot swap the target) and checks that the peer is that address. The
   host name is still used for TLS SNI and certificate verification.

| Preset                              | Addresses                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      | Ports                                      |
| ----------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------ |
| `ConnectPolicy::server()` (default) | Public unicast only. Refused: loopback, private (RFC 1918, ULA `fc00::/7`, site-local), link-local, shared/CGNAT `100.64.0.0/10`, multicast, broadcast, unspecified, documentation/benchmark/reserved ranges, IPv6 outside `2000::/3`, cloud metadata (`169.254.169.254`, `169.254.170.2`, `169.254.169.253`, `100.100.100.200`, `192.0.0.192`, `fd00:ec2::254`), and IPv6 forms embedding a refused IPv4 address (IPv4-mapped, IPv4-compatible, NAT64 `64:ff9b::/96`, 6to4 `2002::/16`; local-use NAT64 `64:ff9b:1::/48` takes the strictest class its embedded IPv4 address may have under any RFC 6052 prefix length, by the same full table, and is private only when every reading is private or public). | 993, 143, 465, 587 (`STANDARD_MAIL_PORTS`) |
| `ConnectPolicy::desktop()`          | Everything except unspecified, multicast and broadcast.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        | any but 0                                  |

An administrator overrides the `server` rules with `allow_host(entry)` and
`allow_port(port)`. An entry is a host name (all its addresses are allowed), an IP
address, or a CIDR network. Cloud metadata addresses are only allowed by an entry for
exactly that address, never by a host name or a network; unspecified, multicast and
broadcast are never allowed.

`allow_endpoint(host, port, private_network)` allows one (host, port) pair only, which
is what the server uses for its configured mail servers: the port is allowed for that
host and no other. An IP-address host allows exactly that address. A host name is
still vetted like any other unless `private_network` is set, in which case it may
resolve to non-public addresses other than cloud metadata (the administrator's
explicit `privateNetwork` statement). There is no other switch.

### Test Connection (single sign-on)

`POST /setup/sso/test` (`api::setup::test_sso`) validates the issuer like First Time
Setup does (`settings::provider_issuer`), then `Oidc::check` fetches the discovery
document and the key set with the sign-in's own client and rules (`oidc::http`), past
the caches and without filling them. The client id and secret are not part of the
request. The answer is a fixed `outcome` (`CheckProblem`), never the provider's words.
It shares the claim and the limits of Detect Settings below, and runs in a task of its
own that holds the claim and writes the audit entry `setup.sso_tested` (host,
`privateNetwork`, outcome) even when the client goes away.

`POST /admin/single-sign-on/providers/{providerId}/test` (`api::sso_admin::test_provider`)
does the same for a saved provider, by id, with no request body. It uses the same claim
and limits, counted per administrator, and writes `sso.provider_tested`. It is refused
to the recovery sign-in.

### Detect Settings (Mailcow)

`Engine::detect_mailcow(host, private_network)` (`crates/wemailit-core/src/detect.rs`)
is the one detection the server runs for `POST /setup/mail-server/detect`. It never
signs in: no password, no Mailcow API key, no `AUTH`/`AUTHENTICATE`, no
`Authorization` header. The desktop app's `account_detect` runs the same detection
(`engine.detect_mailcow(mail.<domain>, true)` within the check time-out) and shows
whether IMAP was found; its view (`{found, imap, smtp}`) is unchanged. Follow-up:
showing the SMTP, Sieve and DAV findings there needs new desktop screens.

1. **Host.** Normalised like the server's `parse_host` (`detect::normalise`: trimmed,
   brackets around IPv6 removed, lower case, trailing dot dropped, IP literals
   canonical; a name resolvers would read as a number, such as `127.1`, `0x7f` or
   `2130706433`, is refused: `looks_numeric`, the same rule as the server). The
   caller gives no ports, paths or schemes: the ports are Mailcow's fixed 993 (TLS),
   587 (STARTTLS), 4190 (STARTTLS) and 443 (`/SOGo/dav/`).
2. **One lookup** (5 s). No answer, or an empty one: `name_not_found`. More than 16
   addresses (`MAX_ADDRESSES`): `too_many_addresses`, nothing contacted.
3. **Every address** is classed; one refused address refuses the host, whatever the
   others are. Never contacted: loopback, link-local, cloud metadata, shared,
   documentation, reserved, multicast, unspecified and the embedded forms
   (`address_not_allowed`), including the local-use NAT64 prefix `64:ff9b:1::/48`,
   whose embedded IPv4 address is classed by the full table in `net.rs` (the
   strictest class over the RFC 6052 layouts), the same rule every mail connection
   uses. Private ranges, **including private IP literals** (stricter than saving,
   where a private literal is allowed as typed), only with `private_network`
   (`private_network_needed` otherwise). A never-allowed address wins over a private
   one.
4. **The policy** is `ConnectPolicy::server()` plus `allow_endpoint` for the host on
   the IMAP and SMTP ports, and `check_connect` must accept every address; when it
   does not, the outcome is `not_allowed_by_policy` (nothing contacted).
5. **Pinned, at most two addresses.** The dialer's resolver is `Resolver::Pinned`
   with the first looked-up address and the first of the other address family
   (`MAX_CONTACTED`, 2); any other name fails, nothing is looked up again, and the
   dialer still vets each address and checks the connected peer (DNS rebinding).
6. **Probes**, all four at once, together bounded by 10 s (and the 15 s overall
   deadline): IMAP greeting then `LOGOUT`; SMTP `EHLO`, `STARTTLS`, `EHLO`, `QUIT`;
   ManageSieve greeting, `STARTTLS`, `LOGOUT` (on the mail host only, as for
   filters); exactly one anonymous `PROPFIND` (depth 0, `resourcetype`) to
   `https://host/SOGo/dav/` through the DAV client on its anonymous budget
   (1 request, 128 KiB; the answer is read up to 64 KiB). The anonymous DAV session
   follows **no redirect at all**: `207` or `401` is found; anything else, or any
   redirect (also to the same host), is `not_offered`. The finding is decided before
   `LOGOUT`/`QUIT`, which have their own 2 s bound and never change it.

Every certificate is verified. The connectors used here report TLS failures typed
(`Error::TlsSetup { problem: TlsProblem, .. }`, `with_typed_tls_failures`):
`certificate_problem` only when certificate verification failed; `not_encrypted`
when the port answered with something that is not TLS (plain text); `tls_failed` when
the handshake broke off or failed otherwise; `trust_store_unavailable` when the
platform certificates could not be loaded. A closed port, broken connection or
time-out is `not_reachable`, a server without `STARTTLS` or something that is not the
service `not_offered`. The engine logs only the outcome and the four findings (no
host, address, banner, certificate or error text); a detection dropped before it ends
logs `Detect Settings cancelled before it ended` (outcome `cancelled`). The answer
carries the outcome and findings, plus the fixed port and security per service.
`Engine::detect_mailcow` has its own bound: `MAX_RUNNING_DETECTIONS` (2) at once in
the engine, more get `Busy`.

**Server route.** `SetupSession` access (setup session cookie and CSRF, `409
setup_completed` afterwards). In order: `parse_host` (422 `host`); one run per setup
session and two server-wide (`AppState::claim_setup_detection`, 429 with
`retryAfterSeconds: 5`, not counted below); the limits `setup_detect_session` (10 per
15 minutes per setup session), `setup_detect_ip` (10) and `setup_detect_global` (100),
429 `rate_limited`, all three checked before any is counted (a refusal by one uses up
none of the others); the detection, in a task of its own that holds the claim; the
audit entry `setup.mail_server_detected` (`actor: setup`, the client address, the
host, `privateNetwork`, the outcome and the four findings). When the client goes away
(the browser aborts the request, the page closes), the handler is dropped, the task
stops the detection, still writes the audit row with outcome `cancelled`, then
releases the claim. There is no Administration mail-server page yet, so there is no
administrator route.

**Web client.** `detectMailServer(host, privateNetwork, signal)` passes the signal to
`fetch` (`ReadOptions.signal`; an abort rejects with `ApiError` status 0, code
`aborted`). The Mail Server step aborts a running detection when the host or the
Private Network box changes, and numbers each detection (`mail.detectRequest`) so an
answer for an old one is never shown. It keeps the host field as typed and shows the
server's normalised host in the answer. A failed request says either that the WeMailIt
server cannot be reached or that it answered with an unexpected status. A session that
ended clears the accepted Setup Code and sends the administrator back to Welcome, as at
Finish Setup. The fake (`fake.ts`) reads hosts like `parse_host` (canonical IPv6,
`looks_numeric`) and keeps the three limits.

**Tests.** `detect/tests.rs` runs the engine's fakes (IMAP, SMTP, ManageSieve, DAV)
on `127.0.0.1` with a test certificate for a fixed name and a fixed resolver: found
with no credentials sent and one lookup, a second detection vetting the new answer
(rebinding to metadata refused), DAV redirects (other host and same host) not
followed, each service on its own, nothing listening (a bound socket that does not
listen, so the port cannot be taken meanwhile), untrusted certificates, plain text on a
TLS port, a handshake broken off, a trust store that cannot be loaded, SMTP and Sieve
without `STARTTLS`, a slow goodbye not changing the finding, servers that never answer
and a slow or unknown name (both on paused time), refused DNS answers (NAT64 included,
too many addresses), the policy refusing, only two addresses contacted, refused IP
literals and numeric names, and a dropped detection closing every connection.
`crates/wemailit-server/tests/setup_detect.rs` covers the route: every refusal with
production rules (no connection), validation and unknown fields, setup session, CSRF
and `409` after setup, the audit entry, the three rate limits (a refusal using up none
of the others) and the defaults, the busy answer, a client going away mid-probe (audit
row `cancelled`, claim released), the newer outcomes and findings, and
found/partial/nothing/certificate cases through `TestHooks::with_detect_ports` (the
only way detection may use loopback; test builds only).

**Needs a real Mailcow.** That a real Mailcow answers each probe as expected (SOGo's
`PROPFIND` answer at `/SOGo/dav/` without credentials, Postfix's `STARTTLS` on 587,
Dovecot's ManageSieve on 4190), behaviour behind a reverse proxy or with
`SKIP_SOGO=y` (DAV `not_offered`), a real public certificate chain, IPv6-only hosts,
and timings over a slow network. See [Tests Against a Real Server](#tests-against-a-real-server).

### Account Setup From An Email Address

`OwnerHandle::lookup_mail_settings(email)` (`crates/wemailit-core/src/autoconfig.rs`,
limits in `engine/mail_settings.rs`) finds the IMAP and SMTP settings the domain of an
email address publishes. The screens follow the approved mockup
`design/mockups/account-setup-from-address.html` (decisions D1 to D15, all as
recommended) and the security review's binding conditions, which are stricter than the
mockup where they differ (see [Where It Appears](#where-the-lookup-appears) below).

**Where it looks, in this order** (the first source with usable settings wins):

1. `https://autoconfig.<domain>/mail/config-v1.1.xml?emailaddress=<address>`: the
   Mailcow (and Thunderbird) autoconfig host. First because it is the mail provider's
   own answer for exactly this address. **The whole address is sent here**, in the
   query, because the format asks for it: it goes to the person's own mail domain. A
   redirect carries only what its `Location` holds, so the address goes on only if
   that host puts it there.
2. `https://<domain>/.well-known/autoconfig/mail/config-v1.1.xml`, **without the
   address**: the domain's web site, which is often run by someone else than the mail
   server, so it comes second.

The web site is asked **only when source 1 was not there**: no such name, no
connection, no answer in time, 404 or 410, another error status, too large, or a page
that is not a settings file at all (what a catch-all web host serves for every name).
When source 1 answered with a settings file WeMailIt cannot use
(`no_secure_settings`), redirected outside the domain (`redirected_elsewhere`), or, on
the server, named a host that is not public (`server_not_public`), the provider has
spoken and the lookup stops: the weaker source does not overrule it.

**Redirects stay inside the domain.** A redirect is followed only to `<domain>` or one
of its subdomains; anywhere else it is not followed (nothing is asked of that host)
and the source gives `redirected_elsewhere`. The settings are a claim about the
person's own domain, so they must come from it; following and showing another host
would ask the person to judge a name they do not know at the moment they are most
inclined to click on. The source address shown is the one that answered, after any
redirects.

Not asked: DNS SRV records (RFC 6186; WeMailIt has only the system's address lookup,
and reading SRV records would need a new DNS library), Microsoft autodiscover, guessed
host names (`mail.`, `imap.` …), and never the public Thunderbird database (it would
tell a third party the person's domain).

**How it fetches.** With the subscribed-calendar fetcher (`FeedFetcher::fetch_document`,
`calendar_feed.rs`), so every rule of that fetcher holds: `https` on port 443 only, no
user name in the address, the name looked up once and refused when any address is
private, loopback, link-local, shared, cloud metadata or reserved (on the server also
the operator's `WEMAILIT_IMAGES_DENY` list), the connection pinned to the checked
address, the certificate verified, at most 3 redirects each checked again (an `http`
one is refused), a plain `GET` with `User-Agent: WeMailIt` and nothing that names the
person (no cookie, no `Authorization`, never a password). Per source: at most 64 KB
(`MAX_BYTES`) and 10 seconds (`FETCH_TIME`). A refused or private address reads as
`unreachable`, as for calendars, so what a name resolves to is never told. **A whole
lookup can take about 27 seconds**: up to 2 seconds waiting for a fetch slot, 10 for
each source, and up to 5 for the host check below; the screen's Looking Up state must
allow for that.

**What it accepts.** The answer is read by the DAV XML reader (`dav::xml::parse`: no
`DOCTYPE`, only the five predefined entities, UTF-8 only, depth and element limits).
Only `clientConfig/emailProvider` is read, and only these servers, with a sign-in
WeMailIt can do: a password sent inside the encrypted connection
(`password-cleartext`, its older name `plain`, or none named). The engine signs in
with IMAP `AUTHENTICATE PLAIN`/`LOGIN` and SMTP `AUTH PLAIN`/`LOGIN` only, so
`password-encrypted` (CRAM-MD5) and its older name `secure` are refused, as are OAuth2
and the rest:

| Server                              | Port | `socketType` | Security |
| ----------------------------------- | ---- | ------------ | -------- |
| IMAP (`incomingServer type="imap"`) | 993  | `SSL`        | TLS      |
| IMAP                                | 143  | `STARTTLS`   | STARTTLS |
| SMTP (`outgoingServer type="smtp"`) | 465  | `SSL`        | TLS      |
| SMTP                                | 587  | `STARTTLS`   | STARTTLS |

IMAP and SMTP entries refused (unencrypted, another port, a sign-in WeMailIt cannot
do, a host that is not a plain name, beyond the first 16) are counted in `refused`.
Usable entries that were not chosen (IMAP 143 next to 993, SMTP 587 next to 465) and
other protocols (POP3) are not counted, so a normal Mailcow file gives 0. TLS from the
first byte is preferred over STARTTLS (owner's decision D7); otherwise the file's
order counts. **With a Mailcow file, which lists SMTP 465 and 587, the suggestion is
SMTP 465 with TLS**, unlike Detect Settings, which tries 587. Both an IMAP and an SMTP
server are needed, or the source gives nothing (`no_secure_settings`). The provider's
display name is never read.

**Hosts in the answer are data, checked before they are shown.** Each must be a plain
DNS name (the `detect::normalise` rules, at most 253 characters) with a dot, not an IP
address and not `localhost`; `%EMAILDOMAIN%` is filled in; an international name is
kept in its ASCII (punycode) form, the form to show. For each suggested host the
answer says (`HostCheck`):

- `place`: `in_domain` (the address's domain or a subdomain) or `elsewhere` (a
  provider on another domain; the screen must make the person confirm that
  deliberately);
- `addresses`, looked up once without connecting: `public`, `not_public` (any private,
  loopback, link-local, reserved or operator-denied address) or `not_found`.

On the **server** a suggestion with a `not_public` host is dropped
(`server_not_public`): the server's connect policy would refuse it anyway, and naming
it would tell a stranger's file which internal names exist. On the **desktop** it is
kept and flagged: a Mailcow at home is often reached by a name that resolves to the
home network, and the desktop may connect there for settings typed in. It is never
silently allowed: the screen must ask for a deliberate confirmation before using such
a host.

**Login names.** A login name other than the address (`%EMAILLOCALPART%`, for
example) is kept only when it is printable ASCII (no spaces, no invisible,
direction-changing or look-alike characters) of at most 256 characters with no
placeholder left. IMAP's and SMTP's are kept apart (`imap_username`,
`smtp_username`): the file may name the address for one and a short name for the
other. The local part of the typed address must be printable ASCII too, because it is
filled into login names.

**The answer** (`MailSettingsLookup`) is `found` (the source, the source address that
answered without its query, IMAP and SMTP with their `HostCheck` and login names,
`refused`) or none, and `tried`: each source that gave nothing, with `not_published`
(404, 410), `unreachable`, `timed_out`, `refused`, `too_large`, `not_settings`,
`no_secure_settings`, `redirected_elsewhere`, `server_not_public` or `busy` (the host
had its share of WeMailIt's requests for now, or asked WeMailIt to wait: every request
of a lookup is counted for the person in the calendar fetcher's budget per site and
honours its holds, so a lookup and calendar refreshes share one budget). `busy` at the
provider's own source stops the lookup: the weaker web-site source is not asked, so
making `autoconfig.<domain>` busy never hands the lookup to whoever runs the web site.
It is a
suggestion: nothing is stored and nothing is signed in to; the person confirms, then
adding the account checks both servers exactly as for settings typed in.

**Limits.** Checked in this order, before anything is fetched: the address
(`invalid_input` for no `@`, a domain that is an IP address or has no dot,
`localhost`, a `%`, a local part that is not printable ASCII, or more than 254
characters); one lookup per person at a time; 10 per person in 10 minutes
(`PERSON_LOOKUPS`, a refused attempt counts too); one of 4 places for lookups in the
engine (`LOOKUPS_AT_ONCE`, half of the 8 fetch slots shared with subscribed
calendars, so calendar refresh always keeps at least 4); one of those 8 fetch slots.
Each limit answers `busy` and fetches nothing. The log has the outcome and the source
at info level, the domain at debug level, never the address. These limits are per
owner, so the setup route below adds its own **per setup session, per client address
and server-wide**.

#### Where The Lookup Appears

**Desktop: Detect Settings** (Settings → Accounts → Add Account, and step 2 of the
desktop's First Time Setup; `accounts/useAccountForm.ts`, `accounts/AccountFields.tsx`,
`accounts/LookedUp.tsx`). One button, two steps (D1): the command `account_lookup`
first; only when every source simply had nothing (`not_published`, `unreachable`,
`timed_out`, `refused`, `too_large`, `not_settings`) does it run `account_detect` (the
Mailcow layout at `mail.<domain>`). After `no_secure_settings`, `redirected_elsewhere`,
`server_not_public` or `busy` it says why and opens Server Settings, without the fallback. An
address the lookup does not take (a `%`, a local part that is not printable ASCII) goes
straight on to the Mailcow layout, as before the lookup existed. A help line under the
address says what is sent and to whom, with the domain in ASCII (D3). While it runs the
status names both sources ("Asking autoconfig.&lt;domain&gt; …, then its web site if it
has none…"): the engine does not report which one it is asking. **Stop** (D10) calls
`account_add_cancel`, which stops either step (the lookup or the Mailcow-layout check)
and gives the check's place back at once, so the next Detect Settings or Add Account
does not wait for the stopped one to wind down; the focus goes back to Detect Settings.
Changing the address stops a running step the same way, and an answer for an older run
is never shown. "WeMailIt Is Busy." (`429 mail_busy`: another lookup or account check
runs) and "Too Many Lookups." (`429 rate_limited`: the engine's 10 in 10 minutes) are
told apart.

**What a lookup or detection filled in belongs to its address** (security review L1):
when the address changes, or Detect Settings runs again, the hosts, ports, security and
Login Name it filled in (and the ticks) are cleared; what the person typed stays. One
address's password is never sent to another address's looked-up servers or login name.

**Settings found** (D4 to D9): both servers with their port and security, each host in
full, in ASCII, with no part of it emphasised (who owns a name cannot be told without
the public suffix list, so nothing guesses it; this replaces the "registrable domain
emphasised" part of the security review's condition 5), the source host in the head and
the source address under the table, a line for a file that came from the web site, the
count of entries left out (D7), and a login name other than the address (D8: filled
into the new **Login Name** field of Server Settings, sent as `username` with
`account_add`; when IMAP and SMTP name different ones, none is filled in and a line
says so). **Nothing signs in until it is confirmed** (binding condition 1): the
settings are filled in only by **Use These Settings**, which needs **I Have Checked
Both Server Names**; Add Account refuses while found settings are neither used nor
replaced by settings typed in Server Settings. Hosts outside the address's domain need
a separate tick, **Use Servers Outside &lt;domain&gt;** (condition 2), worded more
strongly when the file came from the domain's web site rather than from
`autoconfig.<domain>`; this is stronger than D6, which recommended a neutral line
without a confirmation. A host that resolves to a private, local or reserved address
is marked "(private network)" and needs its own tick, **Use A Server On A Private
Network** (condition 3). The Servers Elsewhere sentence names the outside hosts in
full; whether a host is inside the address's domain is the engine's `place`. After Use
These Settings, **Change Settings** opens the filled Server Settings (D5). **Changing any
server, port, security or the Login Name there** makes the settings the person's own:
the found box, its ticks and its "published by" go, and "Settings changed by you. They
were found at &lt;source host&gt;; WeMailIt checks them when you add the account." is
shown instead (the mockup's Changed By You). While they are unchanged and a server
refuses (Cannot Connect, Certificate), the message adds that the settings were
published by the source host and may be out of date (D12); once changed, it does not.
Nothing found shows **What WeMailIt Tried** (D11). The Login Name is checked only when
it is sent (with the server settings); a problem in it opens Server Settings.

`account_lookup {email}` (`commands/accounts.rs`) returns the server's answer shape
below, with `addresses` also `not_public` (kept and flagged on the desktop, never
fetched from). It refuses unknown arguments (there is no private-network allowance),
takes the check slot (one check or lookup at a time) and is stopped by
`account_add_cancel` (`409 conflict`); so is `account_detect`, the Mailcow-layout step.
A busy engine answers `429 mail_busy` (a few seconds), its limit `429 rate_limited`
(600 seconds). `account_add` takes an optional `username`:
printable ASCII without spaces, at most 256 characters, used for both servers; empty,
`null` or the address itself mean the address. A `:` is allowed: IMAP and SMTP send it
quoted or inside `AUTH PLAIN`, where it is harmless, and the CalDAV/CardDAV client
already refuses any user name with `:` before sending it (`dav/client.rs`
`basic_auth`: HTTP Basic would split it), so it is never misread there. The Login Name is kept with the account
and used after a restart, but it **cannot be seen or changed later**: Server Settings
of an existing account has no Login Name (the approved mockup shows it only in Add
Account); a wrong one means removing and adding the account again.

`account_add` also takes `lookedUp: {hosts, privateHosts}` when servers came from Use
These Settings (security review L2): the looked-up host names still in the IMAP or SMTP
host field (at most two), and the hosts **Use A Server On A Private Network** named
when it was ticked (at most two). The mark is kept **per host** (recheck N1): an edit
drops it only for the host field it changed, so typing a Login Name or changing a port
keeps the unchanged looked-up hosts marked, and the form still shows Changed By You. The
tick is per host too (N5): its text names only the hosts shown as on a private network,
and only those are freed; another looked-up host stays held. Each held host must resolve
to public addresses only **at each connection of that add** (the incoming check, the
outgoing check and the save): the dialer resolves once, checks every address and
connects only to the checked ones (`ConnectPolicy::require_public`). A name that
answered a public address to the lookup and a private one at connection time is refused
(`not_allowed`, "this server's name now points to a private network …") and nothing is
connected to. The requirement is a hold counted per host under the dialer's policy lock
(`Engine::require_public` → `PublicOnlyHold`, N3): a stopped add that ends while a
second add of the same host runs never lifts the second one's, and `set_policy` keeps
the holds. **Not built (N2): the rule holds for that add only**: later syncs use the
desktop's own policy, which allows private addresses for servers the person chose.

**Web: the administrator's setup step only** (D2, condition 4). First Time Setup →
Mail Server → Use A Different Mail Server has **Find The Settings From An Email
Address** with **Look Up** and Stop (`setup/web/MailServerStep.tsx`). The same found
box and ticks are shown; Use These Settings fills IMAP and SMTP and clears **This Mail
Server Is On A Private Network**, so the allowance is never applied silently to a
looked-up host (condition 3; the administrator may tick it again). A new address or a
new Look Up clears the servers an earlier Use filled in; changing a filled server or
its port and security after Use shows Changed By You instead of the found box (D5).
"Looked-up servers are public" is shown only while the private-network box is off;
ticking the box after Use counts as a change too and shows Changed By You (recheck N4),
so the screen never says the opposite of what Finish Setup sends.
Stop ends the request, which stops the lookup on the server, and puts the focus back on
Look Up. A refusal with a wait under a minute ("A lookup or detection is already
running") is titled "Try Again Shortly."; the limits are "Too Many Lookups.". **At
phone width** (under 720 px, mockup view 7) Look Up and Detect Settings go under their
field at full width, the found table drops its Security column and writes the security
under each address (`data-sec`), and the server fields stack one per row
(`setup/setup.css`). Link Mailbox
(Settings → Mail Accounts) never takes a server from a lookup: the lookup exists only
on the setup client. There is no Administration → Mail Server form on the web yet, so
D2's "and the same form under Administration" has nothing to attach to; the route
takes the setup session only.

**The route: `POST /api/v1/setup/mail-server/look-up`** (`api/setup.rs`,
`look_up_mail_settings`), setup session plus CSRF token, `409 setup_completed` after
setup; a signed-in session and a device token get `401`. It is not under `/mail`.
Body `{email}` only (unknown fields, such as `privateNetwork`, give `400`); an address
the engine would refuse gives `422` on `email` before anything else. It shares the
setup session's detection claim (one Detect Settings or Look Up at a time per session,
2 server-wide: `429`), then the limits `setup_lookup_session` (10 per 15 minutes),
`setup_lookup_ip` (10 per 15 minutes per client address) and `setup_lookup_global` (100
per 15 minutes), then the engine's own (the fixed owner `setup-lookup`, shared by every
setup session, so 10 per 10 minutes for the whole server during setup; nothing derived
from the setup token is used or logged). The fetcher's budget per site is per owner
too, so every setup session also shares one share of each site (12 requests per site
in 10 minutes, 64 new sites) and the sites' holds: a lookup in one setup session can
make the next one in another see `busy`. Setup is one administrator at a time, so this
is a tighter limit, not a loss. A `busy` source (over its budget, or after it answered
`429`/`503`) stops the lookup there (the web site is not asked instead); the screens
show it as "Try Again Shortly." with What WeMailIt Tried, and do not fall back to the
Mailcow layout. The engine's limit answers `429` with
`Retry-After: 600` and "Too many lookups in a short time"; a busy engine `429` with 5
seconds; an address it refuses `422` on `email`; any other fault `500`, never "Enter a
full email address". A suggestion naming a host that is not public is dropped
(`server_not_public`), so the answer's `addresses` is only `public` or `not_found`.
Closing the request (Stop) stops the lookup. The answer is
`{domain, found: {source, sourceAddress, imap, smtp, refused} | null, tried}` with
each server `{host, port, security, place, addresses, username}`. It writes the audit
entry `setup.mail_settings_looked_up` with the domain and the outcome (`found`,
`not_found` with the problems tried, or `cancelled`); the address is never logged or
recorded. Each suggested server's port must belong with its security (IMAP 993 TLS or
143 STARTTLS, SMTP 465 TLS or 587 STARTTLS); the screens refuse an answer with any other
pair.

**Tests** (`autoconfig_tests.rs`, `engine/mail_settings.rs`) run against a fake HTTPS
site on 127.0.0.1 with a test certificate (`calendar_feed_tests::Site`); suggested
hosts are only resolved through a fixed table, never connected to. They cover: the
order of the sources, that only source 1 gets the address and no request carries a
cookie or `Authorization`; the web site asked after no such name, a 500 answer, a
time-out and a page that is not settings, and not asked after an unusable settings
file; a redirect inside the domain followed and shown as the source, one outside it
(also a look-alike name) not followed; every refusal of a server entry and of a sign-in
name; refused entries counted, alternatives not; a Mailcow-like file (IMAP 993 and
143, POP3 995 and 110, SMTP 465 and 587) giving IMAP 993 and SMTP 465; separate login
names; non-ASCII and invisible characters refused; entities and `DOCTYPE` refused;
private, metadata and shared addresses never contacted (also after a redirect), and
a name with one refused address next to the listener's own good one never asked
(against a control that does reach it); a suggested host that is not public dropped on
the server and flagged on the desktop; `in_domain` against `elsewhere`; answers over
64 KB stopped; and in the engine a second lookup while one runs, the lookup places
full, every fetch slot taken, and the per-person limit. The route's tests
(`crates/wemailit-server/tests/setup_lookup.rs`) cover who may call it, the limits per
session, per client address and per person, the shared claim, the private-address
refusal, `privateNetwork` refused, an address never logged nor in the audit row, and
the web site asked only after autoconfig, Detect and Look Up of one session one at a
time, a client that leaves mid-lookup (recorded `cancelled`, the session freed),
`elsewhere`, and the engine limit for every setup session together; the desktop's
(`apps/desktop/src-tauri/tests/account_lookup.rs`, with `testing::FakeSettingsSite`)
cover the answer, a private host flagged, a host elsewhere, nothing published, Stop of
both steps (the check's place freed at once), busy against the limit, the Login Name
(also after a restart), and a name that answers a public address to the lookup and a
private one at `account_add` (`TestHooks::with_mail_names`); the screens' tests are in `accounts/accounts.test.tsx`,
`setup/web/WebSetup.test.tsx`, `api/lookup.test.ts`, `api/http.test.ts` and
`api/contract.test.ts`. **Needs a real Mailcow:** what
a real Mailcow's `autoconfig.<domain>` answers (its server list and order) and whether
installs have that DNS name and certificate.

### Client Errors

`OwnerHandle` operations return `MailError { code, message, field, rejected }`. The
message may be shown to end users. It never contains store, IO or TLS detail,
addresses or server text, except a short sanitised reason (at most 100 characters,
no control characters) for authentication failures and refused recipients. The
detailed internal `Error` is logged with the owner and operation (`debug` for
`not_found`, `invalid_input`, `busy`; `warn` otherwise).

| `ErrorCode`             | Typical HTTP status | Cause                                                                                                                                                                                                    |
| ----------------------- | ------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `not_found`             | 404                 | Unknown id, another owner's id, or an account removed meanwhile.                                                                                                                                         |
| `invalid_input`         | 400 / 422           | Invalid settings, draft or idempotency key; unencrypted transport.                                                                                                                                       |
| `authentication_failed` | 401 / 422           | Server refused the credentials, or none stored.                                                                                                                                                          |
| `connection_failed`     | 502                 | Could not connect: resolution, policy, refused, TLS, STARTTLS, greeting. Under the `server` policy every cause reads the same (`Could not connect to the mail server.`); the desktop policy adds a hint. |
| `server_rejected`       | 502                 | The server refused a command or answered something unusable (the command name is given, not the server's text).                                                                                          |
| `too_large`             | 413                 | Draft, attachment, body or folder list over a limit.                                                                                                                                                     |
| `busy`                  | 429 / 409           | A fairness limit, or a sync / send with the same key already running. Try later.                                                                                                                         |
| `timeout`               | 504                 | The server did not answer, or the sync time limit was reached.                                                                                                                                           |
| `outcome_unknown`       | 502                 | A message may have been sent; do not resend automatically.                                                                                                                                               |
| `internal`              | 500                 | Store, secret store, MIME or task failure.                                                                                                                                                               |

### Idempotent Sending

`send_message` takes an optional `IdempotencyKey` (1–128 of `[A-Za-z0-9._:-]`),
remembered per account in the store (`send_keys`) for `send_key_retention`, at most
`max_send_keys_per_account` per account. A repeated key returns the first send's
report with `replayed: true` (and its recorded Sent-copy outcome, or `Unknown`), or
`busy` while the first send still runs. A send that failed before anything went out
forgets its key; one with an unknown outcome stays `outcome_unknown`; a key found
pending after a restart is `outcome_unknown`.

The submission runs in its own Tokio task that owns the account access: dropping the
caller's future does not cut off a message handed to SMTP, and the outcome is still
recorded under the key and the Sent copy still saved.

### Replied, Forwarded And Forwarded Attachments

Sending round two (`engine.rs`, `compose/mod.rs`):

- **Marking the original.** After a send with a `DraftLink`, the background Sent-copy
  task (`save_to_sent`) saves the copy under the sync lock and the sync time limit and
  hands its outcome on (recorded under the key, `SentCopyHandle` resolved) as soon as it
  is decided. Then, still under the lock and in the same IMAP session but under a time
  limit of its own (`flag_action_timeout`, account removal cuts it off), `mark_original`
  sets `\Answered` (reply) or `$Forwarded` (forward) with `UID STORE +FLAGS`. So a mark
  that stalls or fails never changes the Sent copy's outcome or the send's result; it is
  only logged (`warn`, "marking the original as answered or forwarded failed"), and a
  `saved` copy no longer means the mark has been tried. `mark_original` looks the
  original up through the owner's scope and does nothing for a message of another
  account than the session's; it skips a message already marked, a read-only folder, a
  folder whose `PERMANENTFLAGS` do not allow the flag (`Selected::answered_flag` needs
  `\Answered`, `Selected::forwarded_keyword` needs `\*` or `$Forwarded`), and refuses a
  changed or missing UIDVALIDITY. A server that sends no `PERMANENTFLAGS` at all allows
  every flag (RFC 3501 section 7.1, "the client should assume that all flags can be
  changed permanently"; also for the Junk keywords). It stores the flags the server
  reports; when the server reports none, it checks with `UID SEARCH` that the message is
  still there (`present`), re-reads the stored flags and adds the mark, and leaves a
  message gone meanwhile to the next sync. A stored mark moves the account's change
  marker (`note_change`), so `GET /mail/sync-status` tells other windows and devices.
- **Reading marks.** `$Forwarded` is already kept in `MessageFlags.keywords` by sync
  (`MessageFlags::forwarded()`, case-insensitive); no migration. Summaries add
  `MAX(m.answered)` and an `EXISTS (… json_each(m.keywords_json) …)` for `forwarded`,
  so `ConversationSummary`, search results and `MailFlagsView` carry `answered` and
  `forwarded`.
- **Forwarded attachments.** `Draft::forward_attachments` (indexes into
  `fetch_body().attachments`) is allowed only with `DraftLink::Forward`; uploaded plus
  forwarded files count against `max_attachments`. Only `forwardable` attachments can
  be named: every part except an inline one with a Content-ID (`cid:` images); an
  inline part without one (some phones send photos so) is forwardable, and the body
  views say which (`MailAttachmentView.forwardable`). The server's and the desktop
  app's `prepare` refuse an index named twice (`duplicate_places`,
  `forwardAttachments[i]` `duplicate`) before anything is looked up; `check_draft`
  refuses it too (`Error::ForwardRefused`). Neither front-end reads the original: only
  `submit` does, once, after the idempotency key is claimed and after the front-end
  checked the send budget. `forwarded_attachments` loads it (cache, or one download)
  and `mime::forwarded_parts` parses it **once**: every entry is checked against the
  listing first (`check_forward_attachments`: not a forwardable file → `NotFound`,
  over `max_attachment_size` → `TooLarge`, all at once as `Error::ForwardRefused` with
  their places), then the parts are decoded one by one with a running total that stops
  at the first file over the limit or over what the draft leaves of `max_draft_size`
  (`InvalidDraft` `draft`). `MailError::forward` carries the places to the front-ends,
  which answer with the shared `forward_refusal` (`422` for `not_found` /
  `duplicate`, else `413 message_too_large` with `forwardAttachments[i]` `too_large`;
  `message` `too_large` via `message_over_limit`; top-level text `MESSAGE_TOO_LARGE`),
  so the server and the desktop app word them identically. An original larger than
  `max_body_size` is `InvalidDraft` `draft` too. The link check comes first, so another
  person's or account's message is the same `link.messageId` `not_found` as a missing
  one.
- **Names and types of forwarded files.** The name is cleaned with
  `file_name::safe_filename` (control, direction and other invisible formatting
  characters, path separators and characters Windows refuses become `_`; at most 120
  characters). `forwarded_content_type` sends `multipart/*` and `message/*` parts as
  `application/octet-stream` (attachments are always base64, which RFC 2045/2046 do
  not allow for those types; an opaque file is safer than a `message/rfc822` part in
  `7bit`/`8bit`, which needs valid bytes and can still be descended into by filters),
  and a forwarded message's name ends in `.eml`. `attachment_leaf` applies the same type
  rule and strips invisible characters from uploaded files' names too.
- **Replays.** The server and the desktop app look the idempotency key up first
  (their own Sent-copy record, then `OwnerHandle::send_key_recorded`, which reads the
  engine's key record without changing it). For a known key neither the send budget
  nor the link nor the original is checked: the engine answers from the record, so a
  retry after a lost answer learns the outcome even when the original was moved or
  deleted meanwhile, and nothing is refetched.
- **Tests.** `send_tests.rs` (marks on the server and locally, keyword-less folders,
  no `PERMANENTFLAGS`, no `\Answered`, UIDVALIDITY changed, read-only folder, another
  account, the fallback without reported flags and with the message gone, the change
  marker, a stalled mark that changes neither the copy nor the send, a refused `UID
STORE` only logged, marks read at sync, files sent, nested messages and hostile
  names, hostile references, the size room, `send_key_recorded`),
  `wemailit-server/tests/send.rs` (the same over HTTP, limits, bad JSON, the retry after
  the original is gone, the budget before the original is read), `src/api/send.rs` and
  the desktop `commands/send.rs` unit tests (the engine's refusals map alike),
  `tests/mail_security.rs` (another person's original), the desktop `mail_commands.rs`
  (forward checks and the retry) and `contract_tests.rs`, and in the web client
  `contract.test.ts`, `Composer.test.tsx`, `composeHelpers.test.ts` and
  `mail/marks.test.tsx`.
- **Clippy allows in sending round two** (counted, each with its reason): 6
  `struct_excessive_bools`, one per flag struct with the new `answered` / `forwarded`
  markers (`ConversationSummary` in `model.rs`, `ConversationSummaryView` and
  `SearchResultView` in the server's `api/mail.rs` and in the desktop `wire.rs`) and
  `imap::session::Selected` (independent facts the server reports). The fake IMAP
  server's `PERMANENTFLAGS` variants are an enum (`imap::fake::PermanentFlags`), not
  more bools, so `FakeState` needs no allow.

### Drafts On The Server (Round One)

The design is `design/mockups/drafts.html`; what a person sees is in
[sending.md](sending.md#drafts). Engine: `engine/drafts.rs` (module docs describe the
removal fence), `store/drafts.rs` (migration 19: `draft_copies`, the chosen Drafts
folder per account; migration 20: each copy's `state` (live, superseded, being
written), its `size` (the `RFC822.SIZE` the server reported right after the save), and
`sent` (`kept_here` / `removing` / `in_sent`); migration 21: `alone`, a From change's copy whose
removal is retried with the "only live copy there" check),
`compose` (`compose_draft`, the `X-WeMailIt-Draft-Id` /
`X-WeMailIt-Draft-Rev` headers, `In-Reply-To` / `References` /
`X-Forwarded-Message-Id`; all `X-WeMailIt-*` headers are left out of a sent message,
which gets its own new Message-ID).

| Operation                                              | Route / command                                                                 |
| ------------------------------------------------------ | ------------------------------------------------------------------------------- |
| `drafts_folder(account)`                               | `GET /mail/accounts/{accountId}/drafts-folder`, `mail_drafts_folder`            |
| `set_drafts_folder(account, Create \| Choose(folder))` | `POST /mail/accounts/{accountId}/drafts-folder`, `mail_set_drafts_folder`       |
| `save_draft(account, draft_id, Draft, manual)`         | `POST /mail/accounts/{accountId}/drafts`, `mail_save_draft`                     |
| `open_draft(message)`                                  | `GET /mail/messages/{messageId}/draft`, `mail_open_draft`                       |
| `choose_draft_copy(DraftChoice)` (round two)           | `POST /mail/messages/{messageId}/draft/choose`, `mail_choose_draft_copy`        |
| `save_draft_to_sent(copy, key)` (round two)            | `POST /mail/messages/{messageId}/draft/save-to-sent`, `mail_save_draft_to_sent` |
| `send(.., Draft { saved_copy, kept_attachments, .. })` | `POST /mail/accounts/{accountId}/send` with `draft`                             |

- **Only the direct predecessor.** A save names the copy it continues (`savedCopyId`,
  `Draft::saved_copy`). The new copy is stored first and its local id found (by reading
  the folder again; else by its UID from `APPENDUID`, or found by its headers, read
  alone); a save whose copy cannot be named fails and removes nothing. Then only that
  predecessor goes, and only when it is this draft's own copy. Every other copy of the
  draft id in the folder that is live (not superseded, not being removed, not left by
  a save that was cut off) means the draft changed elsewhere: everything is kept and
  the save becomes a new draft id (`newer_copy_elsewhere`, `other_copy`). A named
  predecessor that is gone, not found, another person's, or another draft's is no
  predecessor: nothing is removed and the save is stored (`removed_elsewhere`), unless
  files of it are kept (`KeptFilesRefused`, every file by place). The new copy's row is
  written as "being written" before the `APPEND`. A later save of the draft that finds
  such a copy on the server (a save cut off after its `APPEND`, or a `UID REPLACE` whose
  answer was lost) looks it up by its own `Message-ID` and treats it as a real copy:
  recorded as live, kept, listed, and the save says `newer_copy_elsewhere` (it may hold
  text or files no other copy has, so it is never hidden). One not on the server (the
  `APPEND` never happened) is forgotten.
- **The only two permanent removals** in WeMailIt: the predecessor after the newer
  copy was saved, and a draft after its message was sent and the Sent copy saved. Both
  pass `Scope::check_fence` right before the removing command, in the same IMAP
  session; `UID REPLACE` goes through the same check before it is sent. The fence
  checks, for the UID about to be removed: the store's `draft_copies` row is this
  engine's (account, folder path, draft id, the copy's own random `Message-ID`) and is
  the copy being removed (the save's named predecessor, or the sent draft); the server
  reports for that UID exactly one `X-WeMailIt-Draft-Id` with the same id and exactly
  one `Message-ID` with the same value; and its `RFC822.SIZE` equals the size the server
  reported for that copy right after the save (read in the save's own session, not the
  bytes sent, so a server that stores messages with other line endings or headers still
  works). A different size means another program rewrote it with the same headers: it
  is kept, and no longer counted as ours. **No size** (none reported after the save, or
  none now) fails safe: the copy is never removed permanently; it stays on the server,
  its `\Deleted` mark (if a cut-off removal left one) is taken off, and its row is marked
  superseded, so it is neither listed nor a conflict and the next save keeps the draft
  id (as with neither UIDPLUS nor MOVE). A sent draft kept that way is listed as
  `kept_here` and the send answers `not_removed`. The stored UID and UIDVALIDITY
  are only where to look: a copy is found again by `UID SEARCH HEADER
X-WeMailIt-Draft-Id` when they no longer lead to it (so a wrong stored UID never
  strands a sent draft), and it is never trusted by them alone. Then `UID STORE
+FLAGS.SILENT (\Deleted)` and `UID EXPUNGE <uid>` (UIDPLUS), checked gone; on any
  failure `\Deleted` is taken off again. A plain `EXPUNGE` is never sent. Without
  UIDPLUS the old copy is moved to Trash (`UID MOVE`). With neither UIDPLUS nor MOVE
  (or no Trash) the old copy stays on the server and its row is kept, marked
  superseded: the draft keeps its id, the copy is never a conflict and the Drafts list
  does not show it. A draft of another program goes to Trash. A removal that fails is
  kept in `draft_copies.remove` and retried, checked again, at the next sync (at most 20
  per sync). A removal cut off between `\Deleted` and `UID EXPUNGE` (a dropped
  connection, the time limit) leaves the mark on the verified copy with its row still
  marked; the next sync passes the fence again and finishes it, or, when the copy is now
  to be kept, takes the mark off. The fake IMAP server counts `EXPUNGE` and `UID EXPUNGE` separately, and
  the tests assert that a plain `EXPUNGE` is never sent and that no other UID is
  touched.
- **From change.** A save in account B naming a copy in account A removes A's copy
  (checked as above) only when it is still the only live copy of the draft there;
  otherwise both are kept and the save says `newer_copy_elsewhere`. When that removal
  fails it is retried at A's next sync with the same check (`draft_copies.alone`).
- **Two engines on one mailbox.** The desktop app and the server (or two servers, or a
  store that was reset) keep their own `draft_copies`. A draft one of them saved carries
  a WeMailIt draft id but has no row in the other, so the other always treats it as
  changed elsewhere: opening and saving it there keeps the old copy, gives the save a
  new draft id and shows the conflict banner. Nothing is lost; Keep My Copy moves the
  old copy to Trash (round two: that copy is "the other copy", and a foreign base with
  the same UID and `Message-ID` is not counted as changed elsewhere). Removing it for
  good would need a row, and only the engine that wrote a copy may remove it for good.
- **After a send.** The send names the draft by its copy and its draft id
  (`draft.messageId` and the required `draft.draftId`, `Draft::saved_draft_id`): a copy
  this engine wrote is used, and removed after the send, only when its recorded draft id
  is that one (`null` only for a draft of another program); anything else answers like
  a missing draft before anything is sent. The draft goes only once the Sent copy is saved. The send's
  `SentCopyHandle::into_parts` gives what became of it (`DraftRemoval`: `removed`,
  `kept_here` when the Sent copy was not saved, `removing` when the removal is still
  to be done, `not_removed`, also when another tab or device saved over the draft while
  the message was sent: nothing is removed then, and `removing` is answered only when
  the copy really is marked for the next sync); the server and desktop answer it as
  `sentCopy.draftRemoval`. A sent draft still in Drafts is listed with `draft.sent`
  (`kept_here`, `removing`, or `in_sent` after a Save To Sent that left the draft).
- **The Drafts list** has one row per draft message (`Store::drafts_listing`), not per
  conversation; superseded copies and replaced copies still being removed are left out.
- **Drafts folder roles.** A folder with another special use (Inbox, Sent, Trash, Junk,
  Archive, All, Flagged) is never the Drafts folder: not found by name, not accepted by
  Choose (`422 folderId not_allowed`), and Create refuses a folder named Drafts the
  server uses otherwise (`422 mail_action_refused`). Every special-use mark WeMailIt
  knows is a folder `role` on the wire, so a client offers exactly the folders the
  server accepts: selectable ones whose `role` is `null` or `drafts`. A mark WeMailIt
  does not know (such as Gmail's `\Important`) gives no role, and such a folder can be
  chosen; the `422 not_allowed` answer stays as the server's check.
- **Round two** (below) adds choosing a copy and Save To Sent.
- **Errors.** No Drafts folder: `409 drafts_folder_missing` (engine `Refused` with field
  `drafts_folder`). Mailbox full (`NO [OVERQUOTA]`): `507 mailbox_full` (engine
  `ServerRejected` with field `mailbox_full`). A save already running for the draft:
  `429 mail_busy`. An automatic save of a draft over 5 MB (all files counted, kept and
  forwarded ones too) within 2 minutes of the last: `429 mail_busy` with the real
  seconds in `retryAfterSeconds` and `Retry-After` (engine `DraftPaced`, field
  `draft_pace`); a draft not known yet is paced by its account; a `manual` save is
  never held back by that, but a large draft is saved by hand at most once every 10
  seconds (`MANUAL_LARGE_DRAFT_INTERVAL`; `429 mail_busy` with the real wait, engine
  `DraftPaced { manual: true }`, field `draft_manual_pace`), so a client that says
  `manual` on every save cannot upload 25 MB continuously. Kept files the saved copy no longer has: `422` `keptAttachments[i]`
  `kept_file_missing` (engine `KeptFilesRefused`, field `kept_attachments`; with the
  copy itself gone also `savedCopyId` `not_found`, field `saved_copy`); on send the same
  under `draft.keptAttachments[i]` / `draft.messageId`. Nothing is saved, sent or
  removed then. A missing original of a reply or forward is `link.messageId`
  `not_found`.
- **Limits.** The sending limits (`prepare_fields` is shared with send; a save needs no
  recipient). The person's `mail_drafts` window (120 per 10 minutes) counts saves and
  Drafts folder changes, and `mail_drafts_read` (600 per 10 minutes) the folder reads
  and drafts opened, each first, before any id or the body is read; a save holds one of
  the two mail-change slots (taken before the body is read, on the desktop before the
  arguments are) and has the 10-minute request time limit of a send. The desktop app
  has the same windows (`limits.rs` `drafts`, `drafts_read`).
- **Nothing logged.** No subject, text, HTML or address of a draft is logged or
  returned by a save; only ids, times and file metadata.
- **Tests.** `drafts_tests.rs` (append and headers, UID EXPUNGE of exactly the old copy,
  REPLACE, nothing but the verified copy removed, changed and removed elsewhere, another
  program's draft to Trash, no UIDPLUS, no UIDPLUS or MOVE over four saves, a failed
  removal retried, a renumbered folder, mailbox full, read-only folder, no Drafts
  folder, a chosen folder and every refused role, a folder named Drafts with another
  use, kept files and kept files missing (save and send), forwarded files, removal
  after send only when the Sent copy is saved and its `DraftRemoval`, the sent tags, a
  wrong stored UID, a send naming a message outside Drafts, one save at a time, the
  large-draft pace with kept files, `manual` and no draft id, hostile input, two
  sessions saving in turn, a copy rewritten with the same headers, a save cut off after
  its APPEND (the copy kept and listed, never hidden) or before it, a REPLACE whose
  answer was lost, a server reporting other sizes than sent (five saves in a row) or no
  size at all, a size missing at the removal, a removal cut off after its `\Deleted`
  mark (finished at the next sync) and a mark left on a copy now kept (taken off), a
  send that must name the draft's own id and another program's draft sent from without
  one, a draft replaced while sending (`not_removed`), a From change retried at the next
  sync that keeps a copy changed there, the manual pace of a large draft, a failed
  refresh, From change both ways, two drafts of one conversation),
  `wemailit-server/tests/drafts.rs` (the whole life over HTTP with `draftRemoval`,
  hostile input, a missing or foreign saved copy with and without kept files, the
  refused roles and a chosen plain folder, two sessions saving in turn, the large-draft
  pace with `Retry-After` and `manual` (and the 10-second manual pace), a send whose
  `draftId` is another draft's, `null` or missing, a draft kept for a failed Sent copy and its
  `sent` tag, the rate limit and the separate read window), the desktop
  `tests/mail_commands.rs` (drafts through the commands, and the two windows),
  `tests/mail_security.rs` (another person's draft, folder and
  account answer like missing ones), `tests/routes.rs`, `tests/mail.rs`, the desktop
  `commands/drafts.rs` unit tests and `contract_tests.rs`, and in the web client
  `contract.test.ts` and the composer tests.
- **Clippy allows in drafts round one** (counted, each with its reason): 14. Twelve
  `too_many_lines` (`prepare_fields` in the server's `api/send.rs` and the desktop
  `commands/send.rs`, one check per field; `compose_draft`, part by part; the fake IMAP
  server's fetch, one branch per item; `Scope::save_steps`, one server conversation;
  the server's `the_engines_forward_refusals_map_as_on_the_desktop` unit test, forwarded
  then kept-file refusals; the desktop `contract_tests.rs` `errors()`, one error of each
  kind;
  `files_are_kept_from_the_saved_copy_in_order_and_sent_once` in `drafts_tests.rs`, one
  draft's files save by save;
  the two tests in `wemailit-server/tests/drafts.rs`, one draft's life and one hostile
  case after another; `body_ids_not_found` in `tests/mail_security.rs`, one case per
  route; `drafts_are_saved_opened_and_sent_through_the_commands` in the desktop
  `tests/mail_commands.rs`, one draft's life through the commands), one `struct_excessive_bools` (the fake IMAP server's test switches) and the
  module-level `missing_errors_doc` of `api/drafts.rs`, as in the other API modules.

#### Needs A Real Dovecot Test

Nothing here was tried against Mailcow's Dovecot; the fake IMAP server stands in.

- Whether UIDPLUS is offered (expected) and `APPENDUID` comes back for every APPEND.
- Whether REPLACE (RFC 8508) is offered, and that it answers like `APPEND` plus the
  expunge.
- The `\Drafts` special-use mark on Mailcow's Drafts folder, and `CREATE ... (USE
(\Drafts))` with CREATE-SPECIAL-USE.
- Whether `lazy_expunge` is on (expunged copies kept somewhere hidden) and how quota
  counts superseded copies; the exact `NO [OVERQUOTA]` answer to an APPEND.
- How other clients treat the draft headers: whether SOGo, Thunderbird and phone mail
  apps keep `X-WeMailIt-Draft-Id` / `-Rev` when they edit a draft (expected: they drop
  them, so their edits show as "removed elsewhere"), and how they react to a draft
  replaced every few seconds.
- `UID SEARCH HEADER X-WeMailIt-Draft-Id` performance on a large Drafts folder.
- `RFC822.SIZE` of an appended draft: that Dovecot reports it right after the `APPEND`
  (in the same session) and reports the same value later. The fence records that value
  and compares later reads with it, so a server that stores other bytes than it was sent
  still works; one that reports none, or a different value later, keeps every replaced
  copy (hidden, superseded) instead of removing it. Check several saves in a row on
  Mailcow, and that no superseded copies pile up.
- A server with neither UIDPLUS nor MOVE (not Dovecot, but some hosted servers):
  superseded copies stay in Drafts, are hidden from the list, and are never a conflict;
  check that over many saves, and that a sync keeps them hidden.

Inbox watching (IMAP IDLE) was also tried only against the fake server:

- That Mailcow's Dovecot offers `IDLE` in the capabilities after login (expected), and
  which untagged lines it sends during IDLE for new mail (`EXISTS`, `RECENT`), an
  expunge (`EXPUNGE`, or `VANISHED` with QRESYNC enabled: the watcher does not enable
  it), and a flag change from another client (`FETCH`), and how soon.
- Dovecot's own IDLE keep-alive (`* OK Still here` every couple of minutes,
  `imap_idle_notify_interval`) and its limit on an idle connection: the 25-minute
  renewal must come before it; check a watcher left alone for an hour. With the
  keep-alive the 4-minute silence limit (`IDLE_SILENCE`) never fires; without it the
  watcher renews every 4 minutes (one `DONE`/`IDLE` round trip, no new sign-in).
- Whether Dovecot ever ends an IDLE by itself with a tagged `OK` (handled: idled
  again; more than 3 such ends in a row, each within a minute, fail the watcher).
- `mail_max_userip_connections` (Mailcow: 20 per user and IP): one watcher per account
  plus syncs, Sieve and other clients from the same address (a WeMailIt server behind
  one IP with many people on one mailbox) must stay under it.
- That fail2ban / Mailcow's netfilter never sees repeated logins from watchers: one
  sign-in per watcher start, 30 s × 2ⁿ⁻¹ apart after drops of a watcher that was
  idling, none after a refused password, and none before the next sync that works
  after any other answer to the sign-in or a time-out. Check across a Dovecot restart
  (every watcher drops and comes back).
- That `DONE` and `LOGOUT` on shutdown and sign-out, and the dropped connection on
  account removal, leave no connection open on the server (`doveadm who`).
- How often WeMailIt's own changes (marking read, moving) cost an extra sync 30 s
  later in daily use (`mail watcher reported a change` and `background sync` at
  `debug`).

### Drafts On The Server (Round Two)

"Conflicts" and "Copy In Sent Failed" (`design/mockups/drafts.html`): choosing which
copy of a draft to keep, and Save To Sent. The engine is
`crates/wemailit-core/src/engine/drafts/round_two.rs`; the server routes are in
`api/drafts.rs`, the desktop commands in `commands/drafts.rs`, the web parts in
`compose/DraftParts.tsx` (`ChangedElsewhereBanner`, `CompareCopiesDialog`),
`compose/ComposeContext.tsx` (`chooseCopy`, `saveToSent`) and `mail/DraftPreview.tsx`
(`SaveToSentCallout`). No new permanent removal: the copy not kept goes to Trash, and
Save To Sent reuses the second exception (a draft goes only after its copy is in Sent).

- **The conflict, as round one leaves it.** A save that finds another live copy of its
  draft id saves under a NEW draft id (my copy, `M`) and keeps everything else: the
  other copy `O` (named in `otherCopyId`) and, when this composer saved the draft
  before, its older copies `P` (draft id of `O`, rows of this store, same folder, a
  lower UID than `O`). Keep Both therefore needs no request: the web only closes the
  banner.
- **Choosing** (`POST /mail/messages/{M}/draft/choose`, body `{draftId, otherCopyId,
keep: "mine" | "other"}`; desktop `mail_choose_draft_copy` with `otherCopyId` as a
  number). `M` must be the person's own copy in Drafts saved here as `draftId` (else
  `404`). `keep: "mine"` moves `O` and `P` to Trash; `keep: "other"` moves `M` and `P`.
  The answer is ids only: `{outcome: "done" | "changed_again", keptId, draftsFolderId,
trashFolderId, trashed: [{messageId, trashMessageId}], otherCopyId}`; `trashed` lists
  the copy not kept first, `trashMessageId` is its id in Trash when the server named it
  (`COPYUID`), which the web uses for Undo (an ordinary move back to `draftsFolderId`).
- **The fence** (`Scope::choice_fence`), under the account's sync lock, in the IMAP
  session that then moves, right before the move: `SELECT` Drafts (refused if
  read-only); `UIDVALIDITY` equals the stored one; `UID FETCH` of `M` and `O` (sorted)
  with their `Message-ID`, `X-WeMailIt-Draft-Id` and `RFC822.SIZE`, each equal to the
  stored values (and `M` carries its draft id); `UID SEARCH HEADER X-WeMailIt-Draft-Id`
  for both draft ids finds no UID above `M` (for `M`'s draft) or above `O` (for `O`'s),
  rows being removed or superseded aside; the UIDs to move are exactly those checked.
  The folder selected is the one both copies were checked in: when the account's
  Drafts folder changed between the lookups, the answer is `changed_again` with
  `otherCopyId: null`. Any difference: nothing is moved, `changed_again`, and the
  engine syncs Drafts and answers the other draft's newest copy as `otherCopyId` (null
  when none is left, and when that reading runs out of the action's time limit). An
  `O` not stored in this Drafts folder (gone, or another person's or account's message)
  answers the same `changed_again` with `otherCopyId: null`, so a foreign id tells
  nothing about the message.
- **The move** is the mail actions' move to Trash (`trash_plan`, `trash_in`, in the
  same session): `UID MOVE`, or with UIDPLUS and no MOVE `UID COPY` + `UID STORE
+FLAGS.SILENT (\Deleted)` + `UID EXPUNGE` of exactly those UIDs. With neither MOVE
  nor UIDPLUS, or when the account has no Trash folder (`trash_plan` turns the move's
  `target` problem into `Refused`), it is refused (`422 mail_action_refused`) and
  nothing changes. A Drafts folder gone meanwhile answers as a save's: `409
drafts_folder_missing`. A plain `EXPUNGE` is never sent; the tests count it.
- **Claims.** The draft's `SaveClaim` (against an autosave or a second choice, `429
mail_busy`) is taken before the work and moved into the detached task
  (`run_detached`), so it is held until the move and its store update end, whatever
  the caller does with its future. Save To Sent holds its claim the same way.
- **The web.** Before choosing, the composer's latest text is saved (`saveFirst`); if it
  cannot be, nothing is chosen. While the choice runs the draft is `choosing`: the
  saver does not save it and the composer is read-only, so the copy chosen is the one
  compared. Use The Other Copy reads `O` (`openDraft`) before choosing, then loads it
  into the composer (a new `uid`, so the editor starts fresh) and saves on as `O`'s
  draft. `changed_again` with a copy reopens Compare Copies with "The Other Copy Changed
  Again"; without one the banner closes and a note says nothing was moved.
- **Save To Sent** (`POST /mail/messages/{messageId}/draft/save-to-sent`, body
  `{idempotencyKey}`; desktop `mail_save_draft_to_sent`). When a send's Sent copy is not
  saved, the engine keeps the message as it was sent (`keep_sent_message`, migration 22,
  table `draft_sent_copies`), and the Drafts listing says `sentCopyMissing: true` on the
  `kept_here` row. Save To Sent: `UID SEARCH HEADER Message-ID` in Sent (checked exactly
  on the fetched header; a match marked `\Deleted` does not count, since another client
  may expunge it at any time) and, when absent, `APPEND Sent (\Seen)` of the kept bytes;
  then the Sent folder is read again, the kept message forgotten and the draft retired
  as after a send (the second exception, with its fence). A draft copy sent twice
  without a Sent copy keeps both messages (one row each, key `(account, draft
Message-ID, sent Message-ID)`); Save To Sent saves each, oldest first, dropping each
  one's bytes as soon as it is in Sent, and the draft goes only when all are there (a
  failure part-way leaves the draft and the rest, and a retry does not save the first
  again). All under one action time limit. The answer: `{sentFolderId,
sentMessageId, alreadySaved, draft: "removed" | "removing" | "not_removed",
replayed}`. A draft that stays (`not_removed`: it changed elsewhere, or the server
  can neither remove nor move it) is marked `in_sent`, so the listing says `sent:
"in_sent"` with `sentCopyMissing: false` ("Sent · Now In Sent"), never `kept_here`
  again; a later sync that keeps it does not turn it back (`mark_draft_copy_kept`).
  The key is recorded in `send_keys` as `save-to-sent/{copy}/{key}` (with
  the in-flight set of sends): a repeat answers the stored answer with `replayed:
true`, also after the draft is gone; a failure forgets the key, so Try Again with the
  same key really tries again. The web makes one key per press and keeps it for its
  retries. Errors: `507 mailbox_full`, `422 mail_action_refused` (nothing waiting, no
  Sent folder, read-only), `429 mail_busy` (this draft is being saved) or `429
rate_limited` (the draft requests' window; the web client tells them apart by
  `throttled`); the draft stays.
- **Kept sent messages are bounded** (`store/drafts.rs`). A row of `draft_sent_copies`
  (a whole message, Bcc and files included) goes when: its copy in Sent is saved; its
  draft copy leaves its Drafts folder by any path (`remove_uids`, which covers a sync
  that sees it gone, a removal or replacement by this engine and another client's
  delete; `apply_move`, which covers a move to Trash, also by a choice; Undo does not
  bring the row back); the draft copy's `draft_copies` row is forgotten
  (`forget_draft_copy`, or pushed out by `MAX_DRAFT_COPIES`); it is older than
  `MAX_SENT_COPY_AGE` (30 days); or it is beyond `MAX_SENT_COPIES` (20) or
  `MAX_SENT_COPY_BYTES` (64 MiB) per account, the oldest first. The sweep
  (`sweep_sent_copies`) runs when a message is kept, when a draft copy is recorded, at
  each account sync (`retire_pending`) and when the store opens (all accounts). Stored
  copies dropped only to be fetched again at once (they did not match the server's,
  `remove_uids_to_fetch_again`) and a folder reset (`UIDVALIDITY` changed) keep their
  rows. When a row goes, its draft stays as the person's copy ("Sent · Kept Here")
  without Save To Sent; nothing on the mail server is touched.
- **Limits and logs.** Both routes count against the person's `mail_drafts` window
  (`429 rate_limited`) and take a mail-action slot (`429 mail_busy`, also for a draft
  being saved or saved to Sent); authorization is the owner lookup of the other drafts
  routes, which runs before the body is read on both the server and the desktop (for
  Save To Sent, an unknown draft with a bad key is `404`, as a bad body is), and the
  body's other id gets the same answer whether it is missing or not the person's. Any
  message stored in this Drafts folder can be the other copy, another program's draft
  too (the web fake follows the same rule and order, and can answer `mail_busy`).
  Nothing of a message's content is logged or audited: the `error = %err` log lines of
  round two print store (SQLite) errors, which carry no bound values.
- **Fixed on the way.** A foreign WeMailIt base (no row here, the same UID and
  `Message-ID`) is no longer counted as a copy changed elsewhere in round one's save.

#### Needs A Real Dovecot Test (Round Two)

- `UID MOVE` from Drafts to Trash and the `COPYUID` it answers (Undo needs the Trash
  UID); the `UID COPY` + `UID EXPUNGE` path on a server without MOVE.
- `UID SEARCH HEADER Message-ID` in Sent on Dovecot (substring match; WeMailIt checks the
  fetched header exactly) and its speed on a large Sent folder.
- `APPEND` to Sent with `(\Seen)` and the stored size; what SOGo shows for a message
  appended later than it was sent (its `Date` is the sending time).
- `NO [OVERQUOTA]` for the APPEND to Sent, mapped to `507 mailbox_full`.

### Mail Actions

`OwnerHandle` operations that change mail (`engine/actions.rs`; the SQL is in
`store/actions.rs`):

| Operation                                                  | What it does                                                                                                                                               |
| ---------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `set_flags(ActionSelection, FlagChange { seen, flagged })` | `UID STORE +FLAGS` / `-FLAGS` (one per direction, not `.SILENT`, so the server reports the resulting flags, which are stored)                              |
| `mark_read_on_open(folder, conversation)`                  | `\Seen` for the conversation's messages in that folder: the explicit read-on-open path. `fetch_body` keeps using `BODY.PEEK` and never marks anything read |
| `move_messages(selection, MoveTarget)`                     | To a folder by id (same account, selectable, not virtual), or by role: `Inbox`, `Archive`, `Trash`, `Junk`                                                 |
| `archive`, `move_to_trash`, `mark_junk`                    | `move_messages` to that role                                                                                                                               |
| `mark_not_junk(selection)`                                 | From Junk only, to the Inbox                                                                                                                               |

`ActionSelection { folder, messages, conversations }`: a conversation stands for its
messages **in that folder only**. Every id is looked up within the owner (and a
restricted handle's scope) and must be in the folder; anything else is `not_found`,
uniformly. The folder must be selectable. At most `EngineLimits::max_action_messages`
(1000) messages, checked before and after expanding conversations. The result is an
`ActionReport` with one `ActionResult { message, outcome, moved_to }` per message.

- **Server first.** The engine logs in, `SELECT`s the folder (a stored `UIDVALIDITY`
  that no longer matches is refused: sync first; a `READ-ONLY` select is refused), runs
  the commands, and changes the store only for what the server confirmed. Messages the
  server no longer has (no `FETCH` reply, then absent from a `UID SEARCH`) are `gone`
  and removed locally.
- **Moves.** `UID MOVE` when the server has `MOVE`; otherwise `UID COPY`, `UID STORE
+FLAGS.SILENT (\Deleted)` on exactly those UIDs and `UID EXPUNGE` of exactly those
  UIDs (`UIDPLUS`; plain `EXPUNGE` is never sent). If the expunge fails, `\Deleted` is
  removed again and the messages are `copied_not_removed`. Neither `MOVE` nor
  `UIDPLUS`: `refused` before any command changes anything. Afterwards a `UID SEARCH`
  checks which source UIDs are really gone.
- **Batches.** UID sets are built from stored integers and split so that no command
  names more than `MAX_UID_SET_LEN` (1000) bytes of set (`session::uid_batches`, runs
  kept whole where they fit); every command of a move or flag change goes per batch.
- **Detached, store update included.** After the sync lock is taken, the server work
  and the store update run in a task of their own (`run_detached`): a caller that goes
  away (closed tab, request time-out) cannot stop a move half-way or skip its store
  update, which happens under the same sync lock.
- **Cut-off moves.** Each batch records its phase before each command (`Phase` in
  `engine/actions.rs`). If a move ends early (I/O error, `action_timeout`), and the
  copy fallback may have left `\Deleted` on originals, the engine reconnects once (at
  most 30 s, `RECOVERY_TIMEOUT`), checks which originals are still there and clears
  `\Deleted` on exactly those. Per message: `copied_not_removed` (cleared),
  `copied_marked_deleted` (clearing failed or could not be tried), `unknown` (a
  `UID MOVE` or `UID COPY` without a completion, a `UID MOVE` refused after some
  messages left, or a failed check after `MOVE` without `COPYUID`), `done` / `gone` /
  `failed` when known. With any of the first three, both folders' stored
  `highestmodseq` is cleared (`Store::mark_for_resync`) so their next sync fetches all
  flags and compares UIDs. Account removal does not interrupt a move (it waits for it,
  bounded by the two time limits); flag changes are interrupted.
- **Local copy after a move.** With a `COPYUID` response (tagged or untagged), the moved
  messages are inserted in the target folder under their new UIDs (flags, body, search
  index, threading in the target's scope, so Junk/Trash stay separate) when the target's
  stored `UIDVALIDITY` matches and every batch's `COPYUID` names the same validity;
  otherwise the target picks them up at its next sync. A `COPYUID` naming a UID twice
  (in either set) is ignored. If a row already exists under the new UID (a sync stored
  it first), it is reused only when Message-ID, size and internal date match; otherwise
  it is left alone and the moved message waits for the next sync.
- **The sync checks such copies.** `fetch_new` fetches the envelope, size and internal
  date of rows already stored at or above the last sync's `UIDNEXT` (the copies a move
  stored), replaces any that do not match the server's message
  (`Store::mismatched_copies`), and removes stored rows in that range that `UID SEARCH`
  does not return (only when the search returned something). The expunge check
  (step 4) already removed such rows whenever the counts differed; this makes it
  happen in the same sync regardless.
- **Junk keywords.** When the target folder's `PERMANENTFLAGS` allow keywords (`\*`, or
  both `$Junk` and `$NotJunk`), Junk and Not Junk set `$Junk` / `$NotJunk` on the moved
  copies (named by `COPYUID`) **after** the move, best effort, `.SILENT`: a refused move
  leaves no keyword on a message still in the Inbox. Without `COPYUID` the keywords are
  not set.
- **Concurrency.** Actions take the account's sync lock, waiting up to
  `action_lock_wait` (10 s, `Access::SyncWaitFor`) before answering `busy`. Moves are
  cut off after `action_timeout` (2 min), flag changes after `flag_action_timeout`
  (20 s, at most `action_timeout`). Flag changes use `+FLAGS` / `-FLAGS`, so a
  different flag changed elsewhere meanwhile is kept; for the same flag the later change
  wins (no `UNCHANGEDSINCE`). Flags the server reported before a flag change failed are
  stored.
- **Connections.** Every action logs in, selects, works and logs out; there is no
  connection cache. The web client sends at most one automatic mark-read per
  conversation the person keeps open for about a second, so there is nothing to
  coalesce cheaply. A per-account cache of one selected, idle session (reused by the
  next action within a few seconds, checked with `NOOP`, dropped on any error, on
  account removal and when the sync takes the lock) would save the login; it is not
  built.
- **Errors.** Tagged `NO` with `READ-ONLY`, `NOPERM`, `CANNOT`, `TRYCREATE` or
  `NONEXISTENT` becomes `ErrorCode::Refused` with a fixed text; validation problems are
  `invalid_input` with field `target`, `change` or `messages`. Folder names reach IMAP
  only as quoted strings or literals (`Command::astring`), never as atoms. A refused
  command (`Error::CommandFailed`) displays and logs only the command name and the
  response code (`IMAP UID MOVE failed [SERVERBUG]`), never the server's text.
- **Tests.** `action_tests.rs` runs the operations against the fake IMAP server with
  `MOVE` and `UIDPLUS` on and off, with and without CONDSTORE/QRESYNC: the conversation
  scope, concurrent changes, gone messages, read-on-open, threading and search after a
  move, no Archive folder, no permanent delete, junk keywords (and none after a refused
  move), refusals, copied-not-removed, the cap, busy, non-selectable folders, a folder
  name with quotes and backslashes, and another account's folder. Cut-off moves use the
  fake's `drop_before` / `drop_after` (connection closed before or after carrying out a
  verb), `fail_after` (carried out, then `NO`), `Hold` and a short `action_timeout`:
  the caller dropped mid-move, the time limit, a connection lost after `UID COPY`,
  before and after the `\Deleted` mark, a failed un-delete, a cut and a partial refusal
  of `UID MOVE`, a lost check after `MOVE`. Also the flag time limit, 300 scattered UIDs
  split into bounded commands, and `copyuid_override` (a forged `COPYUID`) for a reused
  row that does not match, a copy stored under another message's UID and one under a
  UID the server does not have. `owner_tests.rs` covers every new operation for
  cross-owner and restricted-handle refusal. Nothing here has run against a real
  Dovecot yet.

### Searching On The Mail Server (Engine Only)

`OwnerHandle::search_server(ServerSearch) -> ServerSearchResults`
(`engine/server_search.rs`; the command and answer reading in `imap/search.rs`).
No route, desktop command, API contract entry or screen uses it yet: the screens
wait for an approved mockup, and the user docs still say search covers downloaded
mail only.

- **Query.** `ServerSearch { account, folder, include_trash_and_junk, text, field,
since, before, unread, flagged, limit }`. `field` is `all` (IMAP `TEXT`),
  `subject`, `from`, `to` or `body`; every word must match. Checked before anything
  is contacted, as the local search: at most `max_search_chars` characters and
  `max_search_words` words, no control characters (CR, LF, NUL, tab, ESC …), at
  least one condition, `since` not after `before`; `invalid_input` with field
  `search.text`, `search.since` or `search.before`. The `Debug` output of
  `ServerSearch` and `SearchProgram` gives the text's length / word count, never the
  text. There is no "has attachment" condition: IMAP search has none, and
  filtering after the result cap would hide matches silently (each hit says
  `has_attachments`).
- **The command.** `UID SEARCH [RETURN (ALL)] [CHARSET UTF-8] UNDELETED [UNSEEN]
[FLAGGED] [SINCE d-Mon-yyyy] [BEFORE d-Mon-yyyy] <FIELD> <word> …`. Words go out
  only through `Command::astring`: a quoted string (`"` and `\` escaped) for ASCII,
  a literal (`{n+}` with LITERAL+, otherwise synchronising) for anything else.
  `CHARSET UTF-8` only when a word is not ASCII; `RETURN (ALL)` (ESEARCH) only when
  the server lists `ESEARCH`. `NO [BADCHARSET]` (also before a synchronising literal
  is sent) makes the remaining folders `not_supported` without asking again.
- **Folders.** One named folder (any, Junk and Trash too; another account's, or one
  without a stored server path, is `not_found`), or every selectable folder except Junk, Trash (unless
  `include_trash_and_junk`) and the virtual All Mail / Flagged, Inbox first, at most
  `SERVER_SEARCH_FOLDERS` (25); the others are `not_searched`.
- **Bounds.** One server search per person at a time (`busy`); its one connection is
  one of the person's connection permits. `EXAMINE` (read-only) per folder, then the
  answer is read keeping only the newest `limit` UIDs and the count
  (`imap::search::Newest`: a range `1:4294967295` costs at most `limit` steps; the
  answer line itself is read whole first, bounded by the 16 MiB line limit), then
  `UID FETCH (UID FLAGS INTERNALDATE)` of those only. Of the `FETCH` answers, one
  per asked UID is kept (the first); repeats and other UIDs are dropped, and more
  than twice the asked number plus 8 fails the folder (`failed`). A folder's count
  is never more than its `EXISTS`. The candidates of all folders are cut to `limit`
  after every folder. `limit` 0 means 50, at most `SERVER_SEARCH_MAX_RESULTS` (100). Each folder has
  `SERVER_SEARCH_FOLDER_TIME` (20 s), the whole search `SERVER_SEARCH_TIME` (60 s),
  sign-in and details included. A folder that times out or breaks the connection
  ends the search (`timed_out` / `failed`, the rest `not_searched`); a refused one
  (`NO`/`BAD`, also a mailbox gone from the server) is `refused` and skipped.
  Removing the account ends a running search (`not_found`); a caller that stops
  waiting drops it (it changes nothing, so it is not detached).
- **Hits.** All folders' matches newest received first (`INTERNALDATE`, then folder
  order, then higher UID), cut to `limit`. Each folder offers its newest matches by
  UID (the order they reached the server), so with more matches than hits an
  older-UID match (mail copied in with an old received date) may have a later
  received date than a hit. `matched` counts every match in the folders searched,
  `more` says it is more than the hits, `complete` that every folder was searched
  and the hits hold every match (so `more` is false). A hit names `folder_id`, `uidvalidity`
  and `uid`; when the folder's stored `UIDVALIDITY` is the server's and the UID is
  stored, also `message` and `conversation` (store: `Store::messages_by_uid`, plain
  SQL for SQLite and PostgreSQL, no migration). Other hits are listed from the
  items a sync fetches (`ENVELOPE`, `BODYSTRUCTURE`, the snippet bytes, all with
  `BODY.PEEK`), fetched within the same time on the same connection (one new
  sign-in if a time-out dropped it); **they are not stored**, the folder's next
  sync stores them as usual. Their details keep one answer per UID and are capped:
  subject 1 000 characters, snippet 512, at most 20 `from` and 20 `to` addresses of
  at most 320 characters (address and name), no `cc` or reference headers
  (`HIT_*` constants). Hits whose details could not be read in time, or whose
  folder's `UIDVALIDITY` changed before the details, are left out (`complete`
  false).
- **Errors.** When no folder could be searched: `timeout`, `refused` ("The mail
  server refused the search." or "… cannot search for this text …"),
  `server_rejected` for an unusable answer, and sign-in / connection errors as for a
  sync. The search text is never logged; refusals keep the response code only.
- **Tests.** `server_search_tests.rs` against the fake IMAP server (which now
  understands these keys, `CHARSET`, `RETURN` with `FakeState::esearch`,
  `no_utf8_search` and per-message `internal_dates`): quoting of `"`, `{5}`, `\`,
  `(ALL)`; CR/LF, NUL, tab and ESC refused with nothing sent; a UTF-8 literal and a
  US-ASCII-only server; with and without ESEARCH; the cap, `more`, the folder cap;
  unread, flagged and dates; refusals without server text, a gone mailbox, an
  unreadable answer; folder and overall time-outs; the per-person turn; another
  person's account, a hidden account and a foreign folder id. After the security
  review: a server without LITERAL+ (`FakeState::no_literal_plus`) and one that
  refuses the literal (`refuse_literal`); hostile `ESEARCH` / `SEARCH` answers
  (`1:4294967295`, reversed and overlapping ranges, `0`, `*`, several lines) in
  `imap/session.rs` and through the engine; repeated, unasked-for and far too many
  `FETCH` answers, in the search and the details; oversized envelopes; a
  `UIDVALIDITY` changed between search and details and a stored one that differs;
  time-outs in the details and in a later folder (`Hold::after`), with the second
  sign-in; another person searching while one is held; `%`, `*` and `A1 LOGOUT` as
  words. `owner_tests.rs`
  covers it in the cross-owner matrix. Nothing here has run against a real Dovecot.

### Secret Store Contract

`SecretStore` is synchronous and may block; the engine only calls it on Tokio's
blocking pool. Keys are `SecretKey { owner, account, kind }` with the storage name
`owner/<owner>/account/<id>/<kind>` (owner ids cannot contain `/`).
`delete_account(owner, account)` must remove every key of that account at once.
`MemorySecretStore` is the in-memory implementation. The persistent stores are the
server's `mail_secrets` table and the desktop app's Windows Credential Manager store
(see "Desktop App"); both follow these rules:

- **Server**: a table keyed by (owner, account, kind) holding the value encrypted with
  an AEAD (for example AES-256-GCM / XChaCha20-Poly1305) under a key from outside the
  database, with the storage name as associated data so a row cannot be moved to
  another key; `delete_account` as one transaction; no values in logs or errors.
- **Desktop**: the OS keyring (Windows Credential Manager, macOS Keychain, Secret
  Service). One entry per account holding all its kinds as one serialised map, so
  `delete_account` is a single keyring delete; the service name per app and the
  storage-name prefix as the entry name.

### Resource Limits

| Limit                                                                                         | Value                                                                                                                                                                                                        | Defined in                          |
| --------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ----------------------------------- |
| Longest response line; largest response except a full body                                    | 16 MiB (`MAX_LINE`)                                                                                                                                                                                          | `imap/conn.rs`                      |
| Largest literal except in a full body fetch                                                   | 1 MiB (`MAX_LITERAL`)                                                                                                                                                                                        | `imap/conn.rs`                      |
| Largest full body (`BODY.PEEK[]`) response                                                    | 256 MiB (`MAX_RESPONSE`)                                                                                                                                                                                     | `imap/conn.rs`                      |
| Bytes / responses per command                                                                 | 64 MiB (+256 MiB for a body fetch) / 500 000 (`MAX_COMMAND_BYTES`, `MAX_COMMAND_RESPONSES`)                                                                                                                  | `imap/conn.rs`                      |
| Parenthesis nesting parsed (`imap-proto` recurses per level)                                  | 64 in release, 24 in debug builds (`MAX_NESTING`)                                                                                                                                                            | `imap/conn.rs`                      |
| Idle read timeout                                                                             | 60 s (`Connector`)                                                                                                                                                                                           | `imap/session.rs`                   |
| Deadline per command                                                                          | 5 min plus literal allowance (`COMMAND_TIMEOUT`)                                                                                                                                                             | `imap/conn.rs`                      |
| Minimum literal transfer rate                                                                 | 32 KiB/s: every chunk of a literal actually received extends the command deadline by its size / rate (the announced size buys no time); `APPEND` gets n / rate for the n bytes it sends (`MIN_LITERAL_RATE`) | `imap/conn.rs`                      |
| SMTP reply                                                                                    | complete within the timeout (60 s; 600 s after the message data), 8 KiB per line, 256 lines                                                                                                                  | `smtp/client.rs`                    |
| `VANISHED` ranges kept per sync step (more: UID lists are compared)                           | 100 000 (`MAX_VANISHED_RANGES`)                                                                                                                                                                              | `imap/session.rs`                   |
| Unsolicited flag updates kept per sync step                                                   | 100 000 updates and 4 MiB of flag text (`MAX_UNSOLICITED_FLAG_UPDATES`, `MAX_UNSOLICITED_FLAG_BYTES`); more is dropped and the folder's flags are fully resynced next time                                   | `imap/session.rs`                   |
| Flags per message / flag length                                                               | 100 / 256 bytes (`MAX_KEYWORDS`, `MAX_KEYWORD_LEN`); longer flags are dropped                                                                                                                                | `imap/session.rs`                   |
| `UID` items per `FETCH` response                                                              | exactly one; a second fails the command                                                                                                                                                                      | `imap/session.rs`                   |
| Folders per account                                                                           | 10 000 (`MAX_FOLDERS`); more fails the sync, the local list is kept                                                                                                                                          | `store/mod.rs`                      |
| UIDs per `UID SEARCH`                                                                         | 5 000 000 (`MAX_SEARCH_RESULTS`)                                                                                                                                                                             | `imap/session.rs`                   |
| Header-field bytes parsed per new message                                                     | 256 KiB (`MAX_HEADER_FIELDS_BYTES`)                                                                                                                                                                          | `sync.rs`                           |
| `References` kept per message                                                                 | first + last 50 (`MAX_REFERENCES`); `In-Reply-To`: 10; Message-ID header input parsed: 64 KiB (`MAX_MESSAGE_ID_INPUT`)                                                                                       | `thread.rs`                         |
| Inbox watcher (IDLE) connection                                                               | 64 KiB per response (its line and literals together); 1 MiB and 10 000 responses per command and per `IDLE` round (`Limits::WATCH`); more closes the connection                                              | `imap/conn.rs`                      |
| `IDLE` renewed (`DONE` and `IDLE` again)                                                      | every 25 min (`IDLE_REARM`, under the 29-minute server limit of RFC 2177), and after 4 min without a line from the server (`IDLE_SILENCE`)                                                                   | `watch.rs`                          |
| `IDLE` ended by the server itself (tagged `OK`)                                               | idled again; more than 3 in a row (`IDLE_QUICK_ENDS`) each sooner than 1 min (`IDLE_QUICK_END`) fail the watcher                                                                                             | `watch.rs`                          |
| Watcher set-up (connect, login, `EXAMINE INBOX`) / `+` to `IDLE` / `DONE` answered / `LOGOUT` | 2 min (`WATCH_SETUP_TIMEOUT`) / 30 s (`WATCH_IDLE_START`) / 5 s / 5 s (`WATCH_STOP_WAIT`)                                                                                                                    | `watch.rs`                          |
| Server host's wait for a watcher whose person's access ended                                  | 12 s (`WATCH_END_WAIT`), then dropped                                                                                                                                                                        | `wemailit-server/src/background.rs` |
| Change reports queued per watcher                                                             | 1 (coalesced; the queue holds `2 × max_watchers`)                                                                                                                                                            | `background.rs`                     |

Configurable limits (`EngineLimits`, checked by `Engine::open`):

| Field                                                                                | Default                                                                                                                                               | Effect                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| ------------------------------------------------------------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `max_body_size`                                                                      | 64 MiB (at most 256 MiB)                                                                                                                              | Larger messages are not downloaded (`BodyTooLarge`); also the response limit of the body fetch.                                                                                                                                                                                                                                                                                                                                                                  |
| `max_body_fetches` / `max_body_fetches_per_account`                                  | 16 / 2                                                                                                                                                | Concurrent `fetch_body` downloads; further calls wait.                                                                                                                                                                                                                                                                                                                                                                                                           |
| `body_cache_per_account`                                                             | 512 MiB                                                                                                                                               | Cached bodies per account; least recently used are evicted, larger bodies are not cached.                                                                                                                                                                                                                                                                                                                                                                        |
| `max_search_chars` / `max_search_words`                                              | 200 / 10                                                                                                                                              | Longest search text, in characters and in words (words without a letter or digit do not count). Longer text is refused (`invalid_input`, field `search.text`), never cut.                                                                                                                                                                                                                                                                                        |
| `max_search_results`                                                                 | 100 (at most `Paging::MAX_LIMIT`)                                                                                                                     | Largest page of `search`; larger requests are clamped.                                                                                                                                                                                                                                                                                                                                                                                                           |
| `search_timeout`                                                                     | 3 s                                                                                                                                                   | A search running longer is stopped by SQLite's progress handler (`timeout`).                                                                                                                                                                                                                                                                                                                                                                                     |
| `max_attachment_download_size`                                                       | 40 MiB (1 B to 256 MiB)                                                                                                                               | Largest decoded attachment `fetch_attachment` returns (`AttachmentTooLarge`, code `too_large`). The size is checked before decoding and again after. `fetch_attachment` reuses the body path: the cached raw message, or one `BODY.PEEK[]` download (which fills the cache, never sets `\Seen`, and is bounded by `max_body_size` and the body-fetch slots and timeouts); the part is then decoded off the async runtime. There is no separate attachment cache. |
| `sync_budget`                                                                        | 10 min                                                                                                                                                | Soft: a sync stops between fetch batches and folders (`FolderSyncReport::partial`, `AccountSyncReport::deferred`); the next sync continues. At least one batch is always fetched.                                                                                                                                                                                                                                                                                |
| `sync_timeout`                                                                       | 20 min                                                                                                                                                | Hard limit of one sync or Sent-copy save (`Timeout`), at least `sync_budget`.                                                                                                                                                                                                                                                                                                                                                                                    |
| `max_draft_size`                                                                     | 25 MiB                                                                                                                                                | Text + HTML + attachment data of a draft.                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `max_recipients` / `max_attachments` / `max_attachment_size`                         | 100 / 50 / 20 MiB                                                                                                                                     | Per message.                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `max_accounts_per_owner`                                                             | 20                                                                                                                                                    | `add_account` beyond it is `busy`, before any connection.                                                                                                                                                                                                                                                                                                                                                                                                        |
| `max_messages_per_account`                                                           | 250 000                                                                                                                                               | Messages stored per account. Sync stores the oldest new messages first (UID order) and stops at the cap (`FolderSyncReport::quota_reached`, `partial`); `UIDNEXT` stays at the first message not stored. A cap rather than a first-sync window, because a window would break the count-based expunge check, the empty-search safety check and the full-flag ranges, which all assume every UID below `UIDNEXT` is stored.                                        |
| `max_connections` / `max_connections_per_owner`                                      | 64 / 4                                                                                                                                                | Mail-server connections (IMAP and SMTP) open at once, engine-wide and per owner.                                                                                                                                                                                                                                                                                                                                                                                 |
| `max_watchers` / `max_watchers_per_owner`                                            | 256 / 32 (`MAX_WATCHERS`, `MAX_WATCHERS_PER_OWNER`; each 1 to `MAX_CONCURRENCY`, per owner at most `max_watchers`)                                      | Inbox watchers (IDLE connections) open at once, engine-wide and per owner, a pool separate from `max_connections` so a watcher never takes a sync's slot. No waiting: one more is `busy` at once (the background loop tries again after 5 minutes). The background loop also starts at most `BackgroundSyncConfig::max_watchers` (the server sets it to this).                                                                                                   |
| `max_verify_connections`                                                             | 8                                                                                                                                                     | Connections for `verify_login` (Mailbox Login checks), a pool separate from `max_connections`, so checks and syncs cannot starve each other.                                                                                                                                                                                                                                                                                                                     |
| `connection_wait`                                                                    | 10 s                                                                                                                                                  | How long an operation waits for a connection slot before `busy`.                                                                                                                                                                                                                                                                                                                                                                                                 |
| `account_checks_per_owner` / `account_check_interval`                                | 5 / 1 min                                                                                                                                             | Token bucket per owner for `add_account` (the credential check): burst 5, one more per minute. Checked after the cheap validation, before contacting anything.                                                                                                                                                                                                                                                                                                   |
| `send_key_retention` / `max_send_keys_per_account`                                   | 24 h / 1000                                                                                                                                           | Idempotency keys remembered.                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `max_html_size`                                                                      | 2 MiB (at most 16 MiB)                                                                                                                                | Largest HTML part sanitised (decoded size, checked before decoding the text); larger is `too_large` and the text is shown.                                                                                                                                                                                                                                                                                                                                       |
| `max_html_elements` / `max_html_depth`                                               | 50 000 / 256 (at most 1 000 000 / 512)                                                                                                                | Most elements and deepest nesting of the sanitised result; more is `too_complex`. Before each `ammonia` pass a bounded run of the same tree builder stops at twice either (nodes it creates, nesting at any time), so no input makes the real pass build more.                                                                                                                                                                                                   |
| `max_html_attributes` / `max_html_element_attributes` / `html_attribute_bytes_ratio` | 400 000 / 256 / 2 (at most 8 000 000 / 10 000 / 16)                                                                                                   | Attributes on all elements the tree builder creates in one pass (copies of recreated formatting elements included), on one element, and their names' and values' bytes as a multiple of the pass's input length plus 1 MiB; more is `too_complex`. Checked by the bounded run.                                                                                                                                                                                   |
| `max_html_tree_steps` / `max_html_parse_errors`                                      | 50 000 000 / 100 000 (at most 1 000 000 000 / 10 000 000)                                                                                             | Steps the sanitiser's document takes over lists of children in one pass (finding the sibling to insert before, removing, moving children: foster parenting makes this quadratic in a wide document), and parse errors it keeps; more is `too_complex`. Checked by the bounded run. The serialiser's escape scans have a fixed budget (5·10⁹ bytes).                                                                                                              |
| `max_html_image_size` / `max_html_images_total`                                      | 2 MiB / 5 MiB (total at least the per-image size, at most 64 MiB)                                                                                     | Embedded (`cid:` and `data:`) images inlined into the frame document, each and together; larger ones are left out and counted. Each must also declare at most 40 megapixels, 8192 pixels a side and 100 animation frames, all together at most 100 megapixels per message, at most 256 inline parts and 2000 image sources per message (fixed).                                                                                                                  |
| `html_time_budget`                                                                   | 2 s                                                                                                                                                   | Sanitising longer gives `timed_out` (the text is shown; remembered for 10 s, then 1 minute, then 10 minutes while it keeps timing out; a time-out costs 10 starts of `html_render_burst`). The sanitiser checks the deadline itself and stops (each bounded run gets a third of the time left); the caller waits one second more at most.                                                                                                                        |
| `max_html_renders`                                                                   | 4                                                                                                                                                     | Sanitisations at once in the engine; a call waits up to one second (or `connection_wait` when shorter), then `busy`. Cached outcomes need none. Each takes an estimated 120 MB at most (see [HTML Mail](#html-mail)); with the helper process, each is one worker of at most `html_worker_memory`.                                                                                                                                                               |
| `max_html_renders_per_owner`                                                         | 2 (at most half of `max_html_renders`; 1 when that is 1)                                                                                              | Sanitisations at once per person; one more is `busy` at once.                                                                                                                                                                                                                                                                                                                                                                                                    |
| `html_render_burst` / `html_render_interval`                                         | 60 / 1 s                                                                                                                                              | Token bucket per person for sanitisations (cache misses only): burst 60, one more per second; past it `busy`.                                                                                                                                                                                                                                                                                                                                                    |
| `html_worker_memory`                                                                 | 256 MiB (at least `min_html_worker_memory()`: 128 MiB + 36 × `max_html_size` + 10 × `max_html_images_total`, 250 MiB at the defaults; at most 64 GiB) | Memory limit of one HTML worker process with `HtmlWorker::Process` (`RLIMIT_DATA` on Linux, a capped allocator elsewhere); a worker past it is stopped and the message is `too_complex`. See [HTML Mail](#html-mail), **Containment**.                                                                                                                                                                                                                           |
| `max_dav_bytes_per_account` / `max_dav_items_per_account`                            | 1 GiB / 200 000 (not 0)                                                                                                                               | Calendar and contacts (DAV) items stored per account, all its collections together (each collection is also capped at 256 MiB / 50 000). Checked in the transaction that stores a batch; a sync that reaches it stops with `DavSync::TooLargeToKeep` (`limit: account`) and keeps what it has. See [DAV (Calendar And Contacts) Base](#dav-calendar-and-contacts-base).                                                                                          |
| `max_dav_bytes_per_owner` / `max_dav_items_per_owner`                                | 4 GiB / 800 000 (not 0)                                                                                                                               | The same per owner, all accounts together (`limit: owner`).                                                                                                                                                                                                                                                                                                                                                                                                      |

**Search index.** Store migration 4 adds `message_search`, a contentless FTS5 table
(`content=''`, `contentless_delete=1`, tokenizer `unicode61 remove_diacritics 2`,
prefix indexes for 2 and 3 characters) with the columns `subject`, `people` (names and
addresses of From, To and Cc) and `body` (the snippet plus `message_bodies.search_text`,
the plain text of a cached body, at most 64 KiB, `search::MAX_SEARCH_TEXT_BYTES`). The
view `message_search_source` builds a message's row, and triggers on `messages`
(insert, delete, update of subject, addresses or snippet) and `message_bodies`
(insert, delete, update of `search_text`) keep the index in step, so every write path
(sync, expunge, folder reset, folder replacement, account removal, body cache and
eviction) is covered. The migration fills the index for existing rows; bodies cached
before it have no `search_text` and get it the next time they are opened
(`Store::fill_search_text`). Contentless means the index stores no copy of the text.
Bcc and attachment names are not indexed.

Store migration 5 rebuilds the index (table, view and triggers; a contentless table
cannot be altered, so every stored message is indexed again) with a fourth column,
`account`, holding one token per row, `a<account id>`. The search's MATCH expression
is `account : ("a1" OR "a2") AND {subject people body} : (<words>)`
(`store::search_match`): the index itself narrows to the searcher's accounts, so other
accounts' rows are never joined, counted or sorted, and the typed words match only the
text columns (an `a17` typed as a word does not match the account column). FTS5 still
reads each word's whole posting list, which includes other accounts' row ids; isolating
that too would need one index per owner (or a custom tokenizer prefixing every token
with its account), which is not done. `search_tests.rs` covers the narrowing
(`the_index_narrows_to_the_searched_accounts`) and the migration from version 4
(`migration_5_rebuilds_the_index_with_the_account`). Words the Rust side keeps but
SQLite's tokenizer drops (symbols such as `Ⓐ`) give no results, never an error; beside
real words they are ignored (`words_sqlite_does_not_index_find_nothing_without_an_error`).

`OwnerHandle::search(SearchQuery) -> SearchPage` (`model.rs`): each word of the text
becomes one quoted FTS5 string (`"` doubled, control characters removed), so no
operator, column filter or `NEAR` can be typed; the last word gets `*` (prefix). Words
without a letter or digit are dropped; text with none left returns an empty page.
Scope: the visible accounts of the handle (`restricted_to_imap` applies) or the one
asked for (`not_found` otherwise); a folder must belong to one of them (`not_found`
otherwise). Without a folder the Regular thread scope is searched, so Junk and Trash
are left out; with a Junk or Trash folder, that folder's scope. Results are
conversations ordered by their newest matching message (date, newest first; FTS5's
`bm25` is not used), with the same `ConversationSummary` as the folder list and the
account and folder of that message. Every reader and the writer connection has a
progress handler (every 1000 VM steps) that stops a statement past the store's
deadline, set for the length of a search only, or once the search's cancel flag is set
(`SearchQuery::control`, `SearchControl::cancel`; the server sets it when the request
is dropped). Whatever the caller hands to `SearchControl::hold` (the server's search
slots) moves into the blocking store work and is dropped only when that work has
ended. The operation is in `owner_operations!`, so the cross-owner test covers it.

One sync per account runs at a time; a second `sync_account` / `sync_folder` request
for the account is refused as `busy` rather than queued.

### Background Sync Scheduler

`background.rs` holds the scheduler both hosts use to sync accounts by themselves;
each host only says which accounts take part and how one is synced.

- **`Schedule<K>`** is pure: it never reads a clock (every method takes `now`, a
  `tokio::time::Instant`) and draws jitter from a seeded SplitMix64, so its tests are
  exact. `update(now, candidates)` adds and refreshes accounts, and forgets one only
  after it has been missing from the candidates for `max_backoff` (until then it is
  kept, with its backoff and parking, and not taken); `take_due(now)` hands out the
  due ones and remembers the credential each started with; `finish(now, key,
Attempt)` books the result; `manual_synced(key, now)` books a Sync the person
  pressed that worked; `next_wake()` says when to look again.
- **Numbers** (`BackgroundSyncConfig`, checked by `validate()`): `DEFAULT_INTERVAL`
  5 minutes, `JITTER_PERCENT` ±10 % (at most 50), a new account's first sync after
  `first_delay` plus a random part of `first_spread` (`every(interval)` spreads it over
  the first interval), `BUSY_RETRY` 1 minute, `MAX_BACKOFF` 1 hour (at least the
  interval), the candidate list re-read every `REFRESH` 60 s, and `max_parallel` syncs at
  once.
- **Results.** `Synced`: next after the interval ± jitter, failures reset. `Failed`:
  interval × 2ⁿ⁻¹ ± jitter, capped at `max_backoff` (5, 10, 20, 40, 60, 60 … minutes
  at the default: the first retry after one interval). `PasswordRefused`: the same
  backoff, and the account is parked with the `credential` token its sync started with
  (a token that changed while it ran is not parked); it is not taken again until
  `update` sees a different token (a new password) or sees it turn from not ready to
  ready, or `manual_synced` books a pressed Sync that worked; each makes it due (the
  last one interval later) with the failures reset. `Busy` (another sync, or it gave
  way): `busy_retry` ± jitter, not a failure. `Skipped`: the interval, not a failure. A
  candidate with `ready: false` is never taken. `Attempt::of` maps an engine result
  (`busy`, `not_found` and no stored password skipped, any other refused sign-in a
  refused password, the rest failed). A credential change while an account is only
  backing off (not parked) changes nothing. A `Synced` of an account that had failures
  (the connection is back) brings the same group's other accounts that are backing off
  (not parked, not running) forward to `busy_retry` ± jitter, their failures kept
  (`bring_forward`); a `Synced` of an account without failures brings nothing forward.
- **Groups.** Each candidate names a `group` (the server's owner): at most one sync
  per group runs, and at most `max_parallel` in all.
- **Sync slots.** `SyncSlots<G, R>` is the hosts' "one sync at a time per group" mark
  for syncs the person presses and background syncs alike (the server: per owner; the
  desktop: one group `()`); `R` is what a background sync shares with the presses that
  join it (`SharedResult`: the `SyncResult`, plus anything the host needs; the desktop
  adds the password epoch). `begin_background(group, account)` takes a free slot for a
  background sync and returns a `BackgroundSlot`: `until_give_way(work)` runs the
  engine's sync until a press asks it to give way or `stop_background(group)` is
  called (then `None`; dropping the engine's sync keeps what it synced, and the host
  answers with `gave_way_error()`, `busy`), and `finish(result)` lets the slot go
  first, then hands the result to every press that joined (`Joinable` / `Join`, a
  `watch` channel), logs a failure by its code and returns the `Attempt`.
  `sync_pressed(group, account, run)` is a pressed sync: a free slot is taken and
  `run` runs in it; a background sync of the same account is joined (its result comes
  back as `PressedSync::Joined`, and the host handles it exactly like a result of its
  own); a background sync of anything else is asked to give way and the slot is waited
  for, at most `GIVE_WAY_WAIT` (10 s); a pressed sync of another account or a folder
  is waited for without a limit (presses take turns; `Running::Pressed` carries its
  account), and while a press waits (`waiting_presses`) `begin_background` refuses. A
  joined sync that gave way or was stopped lets the press press again (it takes the
  slot, or waits behind a press that came meanwhile), at most `MAX_JOINS` (3) joins. A
  press answers `SyncRunning` (the hosts' `sync_in_progress`) only for a pressed sync
  of the same account still running, a background sync that did not give way within
  `GIVE_WAY_WAIT`, or `MAX_JOINS`.
  The slots live in the hosts, not in the engine, because the "one sync at a time"
  mark is the hosts' (per person on the server, one for the desktop), above the
  engine's per-account sync lock. `joined(group)` and `is_running(group)` let tests
  wait for a join or a release instead of sleeping.
- **`BackgroundHost`** (`candidates() -> Result<_, CandidatesUnavailable>`, `sync(key)
-> Attempt`) is what a host implements; an unavailable list leaves the schedule as
  it was. **`BackgroundSync::spawn(host, config, &Handle)`** runs the loop on the
  given runtime: it re-reads the candidates every `refresh`, starts due syncs in a
  `JoinSet`, and sleeps until the next due time, the next refresh, a finished sync, a
  pressed Sync reported through `manual_syncs()` (`ManualSyncs::synced`) or the stop
  signal. `stop().await` signals and waits for the loop, which shuts the `JoinSet`
  down (running syncs are dropped, which the engine handles like any cancelled sync);
  dropping the handle aborts it. It logs one `debug` line per sync (`outcome`);
  `BackgroundSlot::finish` logs failures at `warn` with the engine's error code.
- **Giving way.** `OwnerHandle::sync_account_in_background` is `sync_account` taken
  with `Access::Background`: it takes the account's sync lock with `try_lock` like a
  Sync (so the engine's own `sync_account` meeting it is `busy`; the hosts never let
  that happen, see **Sync slots**), and watches the account gate's `lock_waiters`
  count. Mail actions (`SyncWaitFor`) and the Sent copy (`SyncWait`) count themselves
  there while they wait for the lock (`LockWaiter`, also when the wait is cancelled),
  and the background sync, once it holds the lock, ends as soon as the count is above
  zero: at once for work already waiting, never for work that came and went before.
  It returns `Busy`; what it synced is kept, and the remembered display outcomes are
  not dropped (only a sync that ran to its end drops them). It is in
  `owner_operations!`, so the cross-owner test covers it.
- **Inbox watching (IMAP IDLE).** `watch.rs` holds the rules and numbers,
  `engine/inbox_watch.rs` the engine side, `Session::idle` the protocol. Each
  candidate the loop may sync (ready, not parked, not missing) gets one watcher,
  a task in a second `JoinSet` running `BackgroundHost::watch(key, WatchControl)`
  (default: `Watched::NotOffered`, so a host without it watches nothing). The planner
  (`Watches<K>`, pure like `Schedule`) starts a watcher only once a sync of the
  account (background, or pressed: `ManualSyncs::synced`) worked with the credential
  token the watcher would start with (`Watches::synced`), at most
  `BackgroundSyncConfig::max_watchers` (default `MAX_WATCHERS`, 256; 0 turns watching
  off), and stops those whose account left, was parked, turned not ready or got
  another credential, by its `WatchStopper` (dropping it stops too). The hosts'
  `watch` runs `OwnerHandle::watch_inbox(account, control)` after the same checks as
  a background sync (the server: `ServerHost::open`, still allowed, Mail Server
  trusted; it stops the watcher when the person's background sync ends,
  `until_not_allowed`, waits at most `WATCH_END_WAIT`, 12 s, for it to end and still
  records a refusal that came meanwhile; the desktop: nothing for **Only When I Press
  Sync**, the password epoch kept). `watch_inbox` returns `Stopped` at once if it was
  stopped before it started, connects only when the account's last sync saw `IDLE` in
  the capabilities (`idle_offered`, kept in memory, forgotten on removal and on new
  servers), listens to the gate's `settings` counter before it reads the account (a
  server change saved meanwhile is never missed), takes a slot of its own limiter
  (`max_watchers` / `max_watchers_per_owner`, never waited for: `busy`), signs in
  with the stored password, opens the Inbox with `EXAMINE` (read-only) and compares
  what it reports with the store (`inbox_behind`: `UIDVALIDITY`, `UIDNEXT`, then
  `HIGHESTMODSEQ` when both have one, else the message count): different means mail
  came while no watcher was connected, and one change is reported. Then it loops on
  `IDLE` with `Limits::WATCH`: an `EXISTS`, `EXPUNGE`, `VANISHED` or `FETCH` (also
  before the `+` and before `DONE` completes) calls the control's `changed`; after
  `IDLE_REARM` (25 minutes) or `IDLE_SILENCE` (4 minutes without a line) it sends
  `DONE` (answered within 5 s, else the connection is cut: a dead connection is
  noticed this way, with no TCP keep-alive needed) and `IDLE` again; a tagged `OK`
  from the server ends that IDLE and it idles again (`IdleEnd::ServerEnded`; more
  than `IDLE_QUICK_ENDS`, 3, in a row within `IDLE_QUICK_END`, 1 min, each fail it).
  On the wire it sends only `STARTTLS` (when used), `CAPABILITY`, `LOGIN` or
  `AUTHENTICATE PLAIN`, `EXAMINE INBOX` (with `(CONDSTORE)` when offered, which
  enables CONDSTORE for that session only), `IDLE`, `DONE` and `LOGOUT`; never
  `SELECT`, `STORE`, `EXPUNGE`, `APPEND`, `COPY` or `MOVE`. The stop is raced against
  every step: while waiting for the `+` (at most `WATCH_IDLE_START`, 30 s) and in the
  middle of a response it marks the connection unusable and drops it (no `DONE` on a
  half-read stream); while idling it ends with `DONE` and `LOGOUT` (each at most
  `WATCH_STOP_WAIT`) when stopped (`WatchEnd::Stopped`) and when the account's
  password or servers change (the `settings` counter moves, bumped after the password
  is stored or deleted: `WatchEnd::Restart`), and drops the connection at once when
  the account is removed (`not_found`; the removal waits for it like for a sync, so
  it never waits on the server, and the desktop's password lock is not held for
  long). A server without `IDLE` (or one that drops it later) is
  `WatchEnd::NotOffered`. A failure before IDLE was reached after the password was
  sent (a sign-in answer that is neither OK nor a refusal, a time-out, `EXAMINE` or
  `IDLE` refused) is `WatchEnd::AwaitSync` (logged at `debug` with its code only);
  before the password was sent (connect, TLS) it is the error. **Own changes**: the
  engine's own connections mark `Gate::activity` before and after every `UID STORE`,
  `UID MOVE`, `UID COPY` and `UID EXPUNGE` (`Session::mark_changes_in`, set in
  `connect_imap`), and every change report carries that time. **Changes**: the loop
  coalesces reports per watcher (`Report`: one queued at most, so the channel of
  `2 × max_watchers` is never full and one account's flood cannot push out
  another's) and `Schedule::changed(key, now, own)` notes the change (`Entry::change`,
  the latest) and makes the account due after `watch_debounce` (2 s), never sooner
  than `watch_min_gap` (10 s) after its last sync (background, or pressed:
  `manual_synced` sets `last_end` too) or after `own`; a parked, not-ready or failing
  account keeps its wait. The noted change is cleared only by a background sync that
  started after it and worked; until then every background sync that ends `Synced` or
  `Busy`, and every pressed sync (`manual_synced`), makes the account due
  `watch_min_gap` after it instead of a full interval, so a change during a pressed
  sync, or one a background sync gave way on, is never lost. **Endings** (`Watched`):
  `Failed` (a watcher that had been idling dropped, timed out, got a bad answer)
  waits `watch_retry` (`WATCH_RETRY`, 30 s) × 2ⁿ⁻¹ ± jitter, at most `max_backoff`; a
  watcher that ran `WATCH_HEALTHY` (5 min) resets the count; `Stopped` may start again
  at once; `NotOffered`, `Restart`, `AwaitSync` and `PasswordRefused` wait for the
  account's next sync that works (`Watches::synced`), so a watcher never signs in
  more often than syncs do and never with an untried password; `Busy` and `Skipped`
  wait `WATCH_BUSY_RETRY` (5 min); `PasswordRefused` also parks the account like a
  refused background sync (`Schedule::refused_while_watching`; the server logs
  `mail.background_password_refused`, the desktop shows Password Needed and keeps the
  password). Stopping the loop stops every watcher and waits at most
  `2 × WATCH_STOP_WAIT` before dropping the rest. The server's
  `stop_background_sync_of` (sign-out, a Mail Account sign-in with a new password)
  also refreshes the candidates at once (`ManualSyncs::refresh`; asks while one is
  queued join it), so the watcher ends without waiting for the next refresh; a
  Settings → Mail change ends it at the next refresh (60 s on the server, 15 s on the
  desktop), like it applies to background syncs. The over-nested-response warning
  (`parse_response`) is logged at most once a minute per process, else at `debug`.
- **Tests.** `watch_tests.rs` checks the planner (cap, start and stop, only after a
  sync with the credential, `Stopped` again at once and `Restart` / `AwaitSync` after
  a sync, backoff and its reset, not offered and refused), the schedule (debounce,
  gap, backoff kept; a change during a pressed sync, one a background sync gave way
  on and one before a failure never lost; WeMailIt's own change and a pressed sync
  holding the next sync off by the gap) and the loop on paused time with a fake host
  (a change runs a sync, an account out of background sync gets no watcher, a refresh
  stops one at once and a burst of refreshes reads once, `max_watchers` 0, a refused
  password parks without retrying until a new credential, a dropped watcher's backoff,
  not offered until the next sync, 10 000 reports of one account never pushing out
  another's, a new credential watched only after a sync with it, shutdown ends it).
  `watch_engine_tests.rs` runs `watch_inbox` against the fake IMAP server
  (`FakeConfig::idle`, `push_idle`, `drop_idle`, `idle_end_self`, `login_reply`):
  changes reported and only read-only commands sent, no `IDLE` no connection, a stop
  before the start, one sign-in for a refused password, `NO [UNAVAILABLE]` and `BAD`
  waiting for a sync, a dropped connection, mail from before the first connection and
  from during a reconnect reported on connecting (and nothing when synced), the own
  change time in a report, a new password, new servers (`update_servers`) and a
  removed password (`remove_password`) restarting, removal dropping the connection at
  once without `DONE`, a server that keeps ending IDLE, the per-owner cap beside
  syncs, the whole loop storing mail pushed during IDLE; and `Session::idle` over an
  in-memory stream on paused time (renewal every 25 minutes; a silent server asked
  again after 4 minutes and a dead one cut off 5 s later; a tagged `OK` ending IDLE
  at once and a `NO` failing it, `BYE`, an oversized line, each asserting the error
  and that it comes at once, with `DONE` answered; changes before the `+` and before
  `DONE` completes; a stop while waiting for the `+` and in the middle of a response
  sending nothing more; a `+` that never comes; an unanswered `DONE`).
- **Tests.** `background_tests.rs` checks the schedule with exact instants (spread,
  jitter bounds, the backoff sequence and its reset, busy and skipped not counting,
  parking until the credential changes or the account turns ready again, parking
  with the credential a sync started with, a credential change during backoff,
  `manual_synced`, not-ready accounts, groups and `max_parallel`, accounts missing
  from a list kept for the longest wait), the loop with `tokio::time::pause` and a
  fake host (interval counts, parking, one per group, a running sync dropped by
  `stop`, nothing after `stop`, a new account joining at a refresh, dropping the
  handle, an unavailable list keeping the schedule, a reported pressed Sync pushing
  the next one), and the slots (a press joining, a press of another account or a
  folder making the background sync give way, a joined sync that gave way or was
  stopped, a press meeting a pressed sync, the bounded wait, `stop_background`,
  `Attempt::of`). No test sleeps in real time. `action_tests.rs`
  (`a_background_sync_gives_way_to_a_mail_action`) holds a background sync on `LIST`
  in the fake IMAP server and checks that a Sync meanwhile is `busy` and a flag change
  gets through; `a_background_sync_ignores_actions_that_ended_before_it` checks that
  actions that finished, or were cancelled while waiting, before a background sync
  took the lock do not end it.

The store has one writer connection behind a mutex. A file database also has up to
four read-only connections (WAL, `query_only`) for reads, so listing, reading
messages and access checks do not wait for a sync's writes; an in-memory database
uses the writer for everything.

Envelope and body parsing runs on Tokio's blocking pool, not on the async workers.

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
with literals, and that passwords stay out of the store and `Debug` output. The fake
can stall a command (`FakeState::hold`) and records offered passwords
(`FakeState::passwords`), which the account-removal race test uses. Timing tests on
in-memory streams use Tokio's paused clock (`start_paused`).

Other crates' tests reach the same fake through the **`test-support`** feature:
`wemailit_core::testing::FakeImap` (implicit TLS on `127.0.0.1` with a fresh
certificate, users, messages, `hold`, login and connection counters) and
`wemailit_core::testing::FakeSmtp` (the fake SMTP server below: users, rejections,
dropping or holding the answer after the message, message and connection counters),
and `TestHooks::trust_roots`, which makes an `Engine` trust those certificates. Enable
the feature only from `[dev-dependencies]`; it does not compile without
`debug_assertions`. Without it, `TestHooks` is an empty struct and changes nothing.
With it, `wemailit_core::TEST_SUPPORT` holds a marker string, and `wemailit-server`
refuses to start (`serve`) when it is set, whatever the build profile. CI job
`rust:release-has-no-test-code` builds the release server and fails if the binary
contains the marker.

`Engine::verify_login_within` checks a mailbox password with one IMAP login (no account
is stored; its own connection pool, `max_verify_connections`) for the server's Mailbox
Login, and reports how far it got on failure (`VerifyFailureKind`):
`BeforeCredentials` (lookup, connect, TLS, greeting), `Rejected` (`NO` with
`AUTHENTICATIONFAILED`, `ALERT` or no code), `Unavailable` (any other refusal) or
`NoAnswer` (timeout or disconnect after the password was sent).
`may_have_been_checked()` is true for `Rejected` and `NoAnswer`, the outcomes the
server counts as guesses. Server-supplied refusal text is logged only at `debug`, sanitised and
at most 200 characters. `Engine::set_policy` replaces the connect policy at run time
(the mode cannot change), so the server can follow the administrator's mail server
settings.

Sending is tested with `smtp/fake.rs`, an in-process SMTP submission server with
switchable implicit TLS / STARTTLS (offering `AUTH` only after TLS, like Postfix on
Mailcow), `AUTH PLAIN` / `LOGIN`, `SIZE`, `SMTPUTF8`, per-recipient rejections, and
misbehaviours (not offering or refusing STARTTLS, injecting data after it, rejecting or
dropping the connection after the message). The fake IMAP server implements `APPEND`.
Composition tests (`compose/tests.rs`) check a golden message and parse composed
messages back with `mail-parser`: non-ASCII headers and bodies, attachments, Bcc
stripping, threading headers and header injection.

### Tests Against a Real Server

`live_tests.rs` runs only when these environment variables are set. The read test
only reads (sync, list, fetch with `BODY.PEEK` over `EXAMINE`); it never changes flags
or deletes mail. The send test (`live_send_and_save_to_sent`, needs the SMTP
variables too) sends one small message with an HTML part and an attachment, to the
account itself unless `WEMAILIT_TEST_SMTP_TO` is set, and appends it to the Sent folder.
Use a throwaway test account.

| Variable                      | Meaning                                                                                              |
| ----------------------------- | ---------------------------------------------------------------------------------------------------- |
| `WEMAILIT_TEST_IMAP_HOST`     | Server host name or IP                                                                               |
| `WEMAILIT_TEST_IMAP_PORT`     | Port                                                                                                 |
| `WEMAILIT_TEST_IMAP_USER`     | Login name                                                                                           |
| `WEMAILIT_TEST_IMAP_PASSWORD` | Password                                                                                             |
| `WEMAILIT_TEST_IMAP_SECURITY` | Optional: `tls` (default), `starttls`, or `plain` (test builds only)                                 |
| `WEMAILIT_TEST_IMAP_CA_FILE`  | Optional: PEM file trusted _instead of_ the system trust store, for IMAP and SMTP (test builds only) |
| `WEMAILIT_TEST_IMAP_VERBOSE`  | Optional: `1` prints subjects, snippets and bodies of the first conversations                        |
| `WEMAILIT_TEST_SMTP_HOST`     | Send test: submission server host name or IP                                                         |
| `WEMAILIT_TEST_SMTP_PORT`     | Send test: port (587 or 465 on Mailcow)                                                              |
| `WEMAILIT_TEST_SMTP_USER`     | Send test: login name; must equal `WEMAILIT_TEST_IMAP_USER`                                          |
| `WEMAILIT_TEST_SMTP_PASSWORD` | Send test: password                                                                                  |
| `WEMAILIT_TEST_SMTP_SECURITY` | Optional: `starttls` (default; `tls` when the port is 465), `tls`, or `plain` (test builds only)     |
| `WEMAILIT_TEST_SMTP_TO`       | Optional: recipient of the test message (default: the account's own address)                         |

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

This listens on IMAP 3143 and SMTP 3025 (plus a REST API on 8080). For other ports,
drop the two `-Dgreenmail.setup.test.*` options (GreenMail refuses to start with both
a setup and a port for the same protocol) and give `-Dgreenmail.imap.port=…`,
`-Dgreenmail.smtp.port=…` and `-Dgreenmail.api.port=…` instead. Add
`-Dgreenmail.users.login=email` to make the full address (`<login>@example.test`) the
login, which the send test needs (SMTP and IMAP logins must match the sender address).
Deliver test mail over SMTP, for example with curl:

```sh
curl --url smtp://127.0.0.1:3025 --mail-from sender@example.test \
     --mail-rcpt <login>@example.test -T message.eml
```

Then run the real-server tests with `WEMAILIT_TEST_IMAP_PORT=3143`,
`WEMAILIT_TEST_IMAP_SECURITY=plain` and the login and password above. For the send
test add `WEMAILIT_TEST_SMTP_PORT=3025`, `WEMAILIT_TEST_SMTP_SECURITY=plain` and the
same host, login and password as `WEMAILIT_TEST_SMTP_*`.

GreenMail creates only `INBOX`, so the send test reports `NoSentFolder` until a Sent
folder exists. Create one with curl to exercise the `APPEND` path:

```sh
curl imap://127.0.0.1:3143 -u '<login>@example.test:<password>' -X 'CREATE Sent'
```

Notes:

- GreenMail has no CONDSTORE, QRESYNC or SPECIAL-USE, so it exercises the fallback
  paths, not the fast paths Mailcow (Dovecot) uses.
- Its IMAPS port (3993) uses a self-signed certificate without a host name, which the
  engine's verification rejects even with `WEMAILIT_TEST_IMAP_CA_FILE`. Use plain 3143.
- GreenMail omits the space before literals in `FETCH` responses
  (`BODY[TEXT]<0>{24}`); the engine tolerates this.
- With `WEMAILIT_TEST_SMTP_SECURITY=plain` the client does not use TLS, so GreenMail
  exercises the SMTP protocol, `AUTH` and the Sent copy, not the TLS paths; those are
  covered by the fake server tests.
- **The web server cannot use GreenMail for Mailbox Login or sync**, by design: it
  accepts only TLS with a certificate that verifies (IMAPS 3993 fails with
  `UnknownIssuer`), and plain 3143 offers no STARTTLS, so it is refused. Both end in the
  uniform `401`, with the cause in the server log. There is no switch to relax this;
  `tests/mail.rs` covers the successful path against the engine's fake server instead.

### Testing With PostgreSQL

The server is moving to PostgreSQL 18 (the desktop app keeps SQLite). Both go
through the adapter crate `crates/wemailit-sql`: one rusqlite-shaped API (`Conn`,
`Tx`, `Row`, `params!`) over rusqlite, and over the synchronous `postgres` client
behind the cargo feature `postgres`. SQL is written once with SQLite placeholders
(`?`, `?N`); on PostgreSQL a small lexer rewrites them to `$N`, skipping strings,
quoted identifiers, dollar quotes and comments, and refusing mixed styles and the
jsonb `?` operators. PostgreSQL errors are shown as SQLSTATE plus constraint, table
and column names only, never the server's message, `DETAIL`, `HINT` or `WHERE`
(they repeat key values) and never parameter values; SQLite errors likewise show
the result code (plus the message of a constraint failure, which names columns
only), never the SQL text or SQLite's message. A PostgreSQL `Conn` runs its own
small Tokio runtime, so connecting and running statements must not happen on an
async worker thread: use it inside `spawn_blocking`, a plain thread or
`std::thread::scope` (on a worker it panics with "Cannot start a runtime from
within a runtime"). Dropping a `Conn` and `CancelHandle::cancel` are safe anywhere.

Rules the adapter applies the same way on both back ends:

- **A failed statement ends the transaction.** PostgreSQL refuses everything after
  a failed statement in a transaction and turns `COMMIT` into a silent rollback, so
  `Tx::commit` rolls back and returns `Error::TransactionAborted` after any database
  error inside the transaction, on SQLite as well. A statement that may fail (an
  insert that may hit a unique constraint) goes inside `tx.savepoint(|sp| ...)`,
  which undoes only that part.
- **`read()` refuses writes** (`ErrorClass::ReadOnly`; SQLite via `PRAGMA
query_only`). **`write()` does not exclude other writers** on PostgreSQL; code
  that reads, decides and then writes uses `write_immediate(lock_key("..."))`, and
  only transactions with the same key exclude each other. Its wait is bounded by the
  lock timeout (`PgConfig::with_lock_timeout`, default 60 s; then `Busy`).
- **Text with a NUL character is refused** as a parameter (`Error::Param`,
  `ErrorClass::InvalidInput`): PostgreSQL cannot store it. The engine therefore
  replaces U+0000 with U+FFFD (`crates/wemailit-core/src/nul_text.rs`) where text from
  outside enters: decoded headers and addresses, snippets and body search text,
  message ids, IMAP folder names (a folder whose path holds U+0000 is left out, as
  a replaced path could name another folder), DAV XML, iCalendar and vCard text.
  The store does it once more for new messages, cached-body text and folder names,
  so a NUL from a missed path cannot fail a sync batch. Raw messages and DAV items
  are blobs and are kept as received (a DAV item that arrived inside XML is kept
  with the replacement). Text a person types is refused where it is entered (the
  composer's headers, the contact and event editors) or stored as JSON, which
  escapes U+0000 (account settings).
- **Placeholders:** in debug builds SQLite runs every statement through the same
  rewriter, so mixed `?`/`?N`, gaps in `?N` and `??` fail in the SQLite tests too.
  Parameter lists are `params![..]`, arrays and slices of one type (`[id]`), `[]`,
  or a `Vec<Value>`.
- **Early stops:** `query_until` (the closure returns `ControlFlow`) stops reading;
  on PostgreSQL inside a transaction it reads through a cursor 256 rows at a time.
  `query_opt` keeps one row in memory. Bind `LIMIT`/`OFFSET` and id lists
  (`Value::IntList`) as parameters: a SQL text is only cached the second time it
  runs, so text built at run time does not push the hot statements out of the
  cache, but it costs a prepare every time. Named prepared statements mean a direct
  connection or a session-mode pooler (not PgBouncer transaction pooling).
- **Prepared statements:** `prepare_cached(sql)` and `prepare(sql)` return a
  `Stmt` with the same calls as `Conn` (`execute`, `query_row`, `query_opt`,
  `query_map`, which returns an iterator, `query_each`, `query_until`), so a
  statement run in a loop reads like rusqlite. `prepare` keeps the text out of the
  SQLite statement cache (for SQL built at run time). `params_from_iter(..)` turns
  an iterator of one parameter type into a parameter list.
- **Deadlines and cancelling:** `conn.watch(timeout, cancel_flag)` stops every
  statement run while the returned `Watch` lives once the timeout passes or the
  flag is set, with `ErrorClass::Cancelled`; `Watch::expired` and
  `Watch::cancelled` tell why. SQLite checks it in a progress handler (every 1000
  steps; the store refuses to open when it cannot be installed); PostgreSQL in a
  helper thread that looks every 20 ms and sends one cancel request to each
  statement that runs. PostgreSQL acts on a cancel request asynchronously and stops
  whatever runs when it arrives, so the connection counts the requests sent and the
  statements they stopped; while one may still be on its way (the statement finished
  first), it runs `SELECT pg_sleep(1)` (in a savepoint inside a transaction) before
  its next statement, when the watch closes and around transactions: the late
  request stops that statement instead, or, if it reached the server between
  statements and was ignored, the wait ends after the second. Inside a transaction
  that already failed it waits until the transaction ended. The engine's search and
  recipient lookups use it.

The engine store (`crates/wemailit-core/src/store`) uses only this crate; it reaches
rusqlite through the `wemailit_sql::rusqlite` re-export only to open the SQLite file
and set its pragmas.

Connections: with TLS (`require`, `verify-full`) channel binding is required, so a
server, or someone answering in its place, that asks for a clear-text or MD5
password, plain SCRAM or no password is refused before the password is sent; the
server certificate must be RSA or ECDSA (an Ed25519 certificate has no channel
binding). Only `sslmode=disable` allows the other methods. TCP keepalives start
after 30 s of silence (10 s apart, 3 probes; the count is fixed by Windows there),
`TCP_USER_TIMEOUT` is 60 s on Linux, the server side gets the same keepalive
settings (`tcp_keepalives_*`), and `statement_timeout` / `lock_timeout` /
`idle_in_transaction_session_timeout` defaults go to the server at connect
(`PgConfig::with_statement_timeout`, `with_lock_timeout`,
`with_idle_in_transaction_timeout`; per connection `Conn::set_statement_timeout`,
`set_lock_timeout`).

Ending a transaction: when PostgreSQL refuses a `ROLLBACK` (a late cancel request
or a statement timeout stops it before it runs, 57014, and the session stays in
the aborted transaction), the adapter tries once more; if the end still cannot be
confirmed the connection reports `is_broken()` and its owner must replace it. A
statement timeout is told apart from a cancel request by its (English) message,
so it does not count as a consumed cancel.

Tests that need PostgreSQL use `wemailit_sql::testing::TestDb` (feature
`test-support`, dev-dependencies only; it refuses to build optimised, so `cargo
test --release -p wemailit-sql` does not build). Each `TestDb` is a fresh schema
named `t<unix time>_<pid>_<n>_<label>`, dropped when the `TestDb` drops (after ending
any session still connected to it, with a 10 s lock timeout); the first one in a
process also drops test schemas older than six hours. The crate enables
`test-support` for its own tests (a dev-dependency on itself), so a plain `cargo
test --workspace` builds and runs the PostgreSQL half too; dev-dependencies never
reach the crates that depend on it, and the desktop build has no PostgreSQL
(`cargo tree -p wemailit-desktop -i postgres` finds nothing).

Start a local server (Windows; the portable PostgreSQL 18 in `G:\pg18\pgsql`):

```powershell
.\scripts\pg-test.ps1 start                 # first run creates the cluster
.\scripts\pg-test.ps1 env | Invoke-Expression
$env:WEMAILIT_REQUIRE_PG = '1'
cargo test -p wemailit-sql --all-features
.\scripts\pg-test.ps1 stop
```

On Linux, `scripts/pg-test.sh` does the same (`eval "$(scripts/pg-test.sh env)"`).
`start` creates the data directory on first use (`initdb` with `scram-sha-256`, UTF-8
and the builtin `C.UTF-8` locale), with a generated password in a file beside it
that the scripts never print, and starts the server on `127.0.0.1` only with
`fsync`, `synchronous_commit` and `full_page_writes` off (test data only). The data
directory and the password file are for the current user only: on Windows `start`
sets their ACL to the current user every time (and fails if `icacls` fails); on
Linux the default directory is under `$XDG_RUNTIME_DIR` (or `~/.cache`), mode 700,
and the password file is created new and checked to be the user's own. `start`
refuses a port another program already uses. After the machine was restarted (or the
server ended) without `stop`, `start` on Windows removes a `postmaster.pid` whose PID
is not a `postgres` process of this data directory, and judges `pg_ctl` by its exit
code alone: the warning `pg_ctl` then writes to stderr ("another server might be
running") is shown, never treated as a failure, and the server recovers as usual.
`pg_ctl`'s output goes through `pg_ctl.out` and `pg_ctl.err` in the data directory,
not a pipe, which the started server would hold open. `WEMAILIT_PG_DATA` and
`WEMAILIT_PG_PORT` choose another data directory and port, for a throwaway cluster
beside the shared one. `env` and `reset` read the port from
the running server's `postmaster.pid` and refuse when this cluster is not running,
so they never point at another server. `status` shows whether it runs, `stop` stops
it, `reset` drops every leftover test schema.

| Variable                               | Meaning                                                                                                           |
| -------------------------------------- | ----------------------------------------------------------------------------------------------------------------- |
| `WEMAILIT_TEST_DATABASE_URL`           | `postgres://user@host:port/db?sslmode=disable`; unset: PostgreSQL tests print `SKIPPED` and pass                  |
| `WEMAILIT_TEST_DATABASE_PASSWORD_FILE` | File holding the password (preferred)                                                                             |
| `WEMAILIT_TEST_DATABASE_PASSWORD`      | The password itself (CI's throwaway service only)                                                                 |
| `WEMAILIT_REQUIRE_PG`                  | `1`: a missing URL fails the PostgreSQL tests instead of skipping them (CI)                                       |
| `WEMAILIT_PG_BIN`                      | Scripts: PostgreSQL's `bin` directory (default `G:\pg18\pgsql\bin`; Linux `/usr/lib/postgresql/18/bin`)           |
| `WEMAILIT_PG_DATA`                     | Scripts: data directory (default `G:\wmi-tmp\pg18-test`; Linux `${XDG_RUNTIME_DIR:-~/.cache}/wemailit-pg18-test`) |
| `WEMAILIT_PG_PORT`                     | Scripts: port for `start` (default `55432`)                                                                       |

The database URL accepts `sslmode=disable`, `require` (encrypted, certificate not
checked) or `verify-full` (the default when unset: system trust store, or the PEM
file in `sslrootcert`, plus the host name), `application_name` and
`connect_timeout` (seconds). `sslrootcert` needs `verify-full`. Other parameters are
refused (named in the error only when the name is a short lowercase word, since it
may be the tail of a password with an unencoded `@`, `?` or `#`), and so are libpq's
`prefer`, `allow` and `verify-ca`. A password file may hold at most 4 KiB; a UTF-8
byte order mark at its start is dropped.

In CI, job `rust:test` runs a `postgres:18-alpine` service with
`WEMAILIT_REQUIRE_PG=1`, so a green job means the PostgreSQL tests ran: the
adapter's, the server's, and the mail store's (Mail Store On PostgreSQL).
`rust:linux-containment` has the same service, but runs only the server's
`html_worker` tests (whose servers keep their data in PostgreSQL), not the
store tests. `rust:test-engine-on-postgres` runs the engine's whole suite on
PostgreSQL (The Whole Engine Suite On PostgreSQL, below) in scheduled
pipelines, and by hand in any other. `rust:clippy` also checks
`wemailit-core` alone, without the `postgres` feature, as the desktop app
builds it.

The adapter refuses a database whose encoding is not UTF8 when it connects
("the database's encoding is LATIN1, not UTF8 ..."): the stores keep text
that PostgreSQL would otherwise convert or refuse character by character
(test `a_database_not_in_utf8_is_refused`, which creates a `LATIN1` database
when the role may). Named prepared statements and session settings (the
lock and statement timeouts, the audit limits, advisory locks held for a
session) need each connection to be one server session for its whole life:
a direct connection or a session-mode pooler. A transaction-mode pooler
(PgBouncer `pool_mode = transaction`) is not supported.

Without the URL, `cargo test` still runs everything that needs no server: the
placeholder rewriter, conversions, error rendering, configuration parsing, TLS
connector construction, and the shared suite in `tests/both.rs` on SQLite. Its
PostgreSQL half, and the spikes in `tests/pg_spikes.rs` (the client inside
`spawn_blocking` and `thread::scope`, dropping and cancelling on a runtime thread,
`u32` binding, `SUM` types, cancel and statement timeout, reconnect after
`pg_terminate_backend`, TLS never downgraded, advisory locks and the lock timeout,
the statement cache bound, a silent `COMMIT` of an aborted transaction), print
`SKIPPED` (visible with `--nocapture`).

### Server Store On PostgreSQL

The server keeps its own data (people, sessions, sign-in settings, stored secrets,
the audit log) in PostgreSQL 18, in one schema (`server` by default). The mail
engine keeps its store in another schema of the same database (`mail` by default;
Mail Store On PostgreSQL, and **The server's mail store** below). The connection
comes from these variables (`config.rs`):

| Variable                          | Meaning                                                                                                                                              |
| --------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------- |
| `WEMAILIT_DATABASE_URL`           | Required to serve: `postgres://user@host:port/db` with the options in Testing With PostgreSQL. Logged only without its password                      |
| `WEMAILIT_DATABASE_PASSWORD_FILE` | File holding the password (preferred)                                                                                                                |
| `WEMAILIT_DATABASE_PASSWORD`      | The password itself                                                                                                                                  |
| `WEMAILIT_DATABASE_SCHEMA`        | Schema name (default `server`; up to 63 lowercase letters, digits and `_`, not starting with a digit or `pg_`, not `public` or `information_schema`) |
| `WEMAILIT_DATABASE_MAIL_SCHEMA`   | The mail store's schema (default `mail`; the same rules, and never the same name as `WEMAILIT_DATABASE_SCHEMA`)                                      |

At start the server warns when the password is inside the URL, and when
`sslmode=disable` is used towards a host that is neither loopback nor a
single-label name (a Compose service such as `db`): plain text is meant for a
private container network only.

`compose.yaml` runs the database as the `db` service (`postgres:18-alpine`, volume
`wemailit-db` at `/var/lib/postgresql`, the PostgreSQL 18 image layout) on an
internal network. Its superuser is `postgres` (password in the Compose secret
`secrets/pg_admin_password`); `scripts/postgres-init/10-wemailit.sh`, run by the image
only on an empty volume, creates the ordinary role `wemailit` (password from
`secrets/db_password`, the same file the server reads) owning the database
`wemailit`, which is all the server needs: as the database owner it may create its
schemas, and advisory locks and its session settings need no privilege. The server
gets `WEMAILIT_DATABASE_URL=postgres://wemailit@db:5432/wemailit?sslmode=disable`.
`scripts/smoke-image.sh` sets up the same and checks the role is not a superuser.
Install, upgrade, backup and external-database steps are in
[Install: Database](install.md#database).

`reset-two-step` uses the same variables. It never creates or migrates the schema
(it refuses one at another version) and waits for a running server's write lock
(up to 60 s).

How `store.rs` uses the database:

- **One connection, one call at a time.** `Db` holds one connection behind a mutex;
  `Db::call` runs a closure with it on the blocking pool, `Db::call_sync` on a
  plain thread. Within one server this is the same one-writer rule SQLite had.
  `Db::call` first waits for its turn as a future (a one-permit semaphore, at most
  `CALL_WAIT`, 15 s, then `DatabaseUnavailable::Busy`), so a slow or unreachable
  database never parks requests on blocking-pool threads. After a failed connect,
  calls fail at once (`DatabaseUnavailable::Unreachable`) for `CONNECT_BACKOFF`
  (2 s) instead of each waiting for the connect timeout. Both errors, wherever they
  are wrapped, are answered `503 server_busy` with `Retry-After: 5` and the same
  calm message ("The server is busy right now. Wait a moment and try again."),
  never with anything about the database; the server log has the detail (as a
  warning). `AppError::calm` in `api/error.rs` does this when a response is made,
  so every route answers alike without listing it. Every other failure stays
  `500 internal`. The web client shows the same busy message for any `503` (a
  proxy's included); on the start screen that answer has its own title, **The
  Server Is Busy**. The desktop app's Server Link tells a busy server apart from
  an unreachable one: a link command that gets a `503` rejects with `503
server_busy` (the same words, the server's `Retry-After`), and a check-in
  answered `503 server_busy` sets `busy` (not `unreachable`) in `link_state`, so
  Settings → WeMailIt Server shows the tag **Server Busy** and **The Server Is
  Busy.** with the same line (see `docs/desktop-link.md`).
- **Replacing the connection.** It is dropped and made again at the next call
  when it is closed, when the adapter could not confirm that a transaction ended
  (`Conn::is_broken`: a `ROLLBACK` stopped twice, for example by a late cancel),
  when a call left a transaction open, and after a call panicked (a new session
  carries no transaction, lock or setting). A connection unused for 10 s is
  checked with `SELECT 1` first, so the first request after a database restart
  gets a new connection rather than an error. A new connection checks the schema
  version again: a newer server that migrated meanwhile stops this one.
- **Timeouts of the server's connection.** `lock_timeout` is
  `SERVER_LOCK_TIMEOUT`, 5 s (what SQLite's busy timeout was): the server's own
  transactions hold the write lock for milliseconds, and every request waits behind
  the one call that waits for a lock. Migrations at start wait up to 60 s.
  `idle_in_transaction_session_timeout` is 60 s, and the server side of the TCP
  keepalive is set as on the client (30 s, every 10 s, 3 probes), so a server that
  vanished mid-transaction does not hold the write lock for the operating
  system's two hours.
- **The write lock.** `store::write_tx` starts a READ COMMITTED transaction
  (whatever `default_transaction_isolation` says) and takes a transaction advisory
  lock named after the schema (`pg_advisory_xact_lock`), so a second process on the
  same schema (the `reset-two-step` command, or a second server by mistake) waits,
  as SQLite's `BEGIN IMMEDIATE` made it wait. It fails when there is no current
  schema (the lock function takes no lock for a NULL key). Every transaction that
  reads, decides and writes uses it: the setup code check and completion, sign-in,
  two-step steps, Mailbox Login's people cap, single sign-on sign-ups, settings
  changes, and the maintenance deletes (start-up purge, the minute's
  housekeeping). Statements outside a transaction are each one atomic statement
  (`UPDATE ... WHERE completed_at IS NULL`, `DELETE ... RETURNING`): under READ
  COMMITTED a second writer waits for the row and checks its condition again.
  Advisory locks are shared by every role that can connect to the database: one
  that holds the key makes the server's writes fail as busy. Give the server a
  database (or at least a cluster) where no untrusted role can connect.
- **Migrations** (`store_pg_schema.rs`) run at start, each in one transaction
  under a lock for the schema, so two servers starting at once take turns. A schema
  newer than the server is refused. A change is a new entry at the end of
  `PG_MIGRATIONS`, never an edit of an applied one. The schema is created only
  when it does not exist (`CREATE SCHEMA` needs `CREATE` on the database even with
  `IF NOT EXISTS`); an existing one is used only when the connecting role owns it
  and everything in it, so a role given a schema of its own needs no privilege on
  the database. The trigger functions pin their `search_path` to the schema
  (`SET search_path FROM CURRENT`).
- **Audit log limits** are settings of the connection
  (`wemailit.audit_max_rows`, `wemailit.audit_retention`), set at connect, and
  applied after every new entry (`store::prune_audit`). The row limit is applied
  by count (identity values are never given back, so ids have gaps), but the
  count is only taken when needed: while `MAX(id) - MIN(id) + 1` (two index
  lookups) is within the cap, so is the number of entries. Past it, the entry
  just past the cap is looked up (a walk of up to `max_rows` index entries) and
  the log is cut to the cap less 1/64 of it, so the next 1/64 of new entries
  are settled by the span again. The log never holds more than the cap.
  Anonymous entries (at most half the cap) are pruned only after an anonymous
  entry; their ids are spread among the others', so such a write may walk up to
  half the cap of the `audit_log_actor` index (test
  `audit_pruning_by_count_runs_now_and_then`).
- **Its own schema.** The server refuses a schema that holds the mail store's
  tables (`message_search`), or a `schema_version` at a version above 0 without
  its own `server_settings`; the mail store refuses the server's schema in the
  same way. Both keep a `schema_version` table, so one schema for both would
  make each read the other's version (`the_server_refuses_a_schema_that_is_not_its_own`,
  `the_mail_store_refuses_a_schema_that_is_not_its_own`).
- **An old `server.db`**: when the data directory still holds one and the schema
  has no server data yet, the server imports it before anything else uses the
  schema (see [Importing An Old server.db](#importing-an-old-serverdb)); if that
  fails, or the path cannot be checked, it refuses to start. Once the schema is in
  use without an import, the file is ignored with a warning that it still holds
  secrets.

**The server's mail store.** `AppState::open` opens the engine with
`StoreLocation::Postgres(options.mail_database())`: the server's `PgConfig` (same
URL, role, password and TLS settings, same connect timeout) with the schema
`ServerOptions::mail_schema` (`WEMAILIT_DATABASE_MAIL_SCHEMA`, default
`wemailit_core::DEFAULT_MAIL_SCHEMA`). The engine makes its own connections (one
writer, up to four readers) beside the server's one. At start, in this order:

1. The mail schema name is checked (`mail::check_mail_schema`: the server schema's
   rules, and never the server's schema; refused already when the configuration is
   read, and again in `AppState::open` for callers that build `ServerOptions`
   themselves).
2. The `server.db` import (`import::server::import_at_start`) runs, then the
   server's schema is opened and migrated (`Db::open`), and its reminder logged.
3. The `mail.db` import (`import::mail::import_at_start`, see
   [Importing An Old mail.db](#importing-an-old-maildb)) runs, then its reminder.
   With `mail.db` there and the mail schema empty (no `schema_version` above 0) it
   imports; a failure stops the start ("cannot import the old mail store ...
   Nothing was changed in the mail store"), while the `server.db` import of step 2
   stays committed. With the mail schema in use without an import of the file, one
   warning is logged and the file is ignored; with an import of another state of
   the file, the start is refused and both ways out are named. Then secrets are
   re-sealed.
4. `Engine::open` opens, creates and migrates the mail schema on a thread of its
   own and takes its one-engine lock (`MAIL_INSTANCE_LOCK_WAIT`, 3 s; a second
   server on the same mail schema is refused with "only one server may use it at a
   time"). A failure is reported as "cannot open the mail store in the PostgreSQL
   schema "mail" (<server, database, user>)", with the adapter's error, which never
   carries the password or the database's own message. The waits are the server
   store's: the connect timeout of the URL (default 10 s) and 60 s for the
   migration lock.

`AppState` exists only once both stores are open, and the listener binds after it,
so `GET /health` never answers before the mail store is open. When the server stops,
the engine is dropped with the state: its sessions end and the schema's lock goes
with them. Tests: `tests/mail_store.rs` (same schema refused, an old `mail.db` that
cannot be imported refused and left byte for byte, an old `mail.db` beside a schema
in use noted once, mail
synced through the API landing in the mail schema, a second server on the same mail
schema refused).

SQL differences from the SQLite version, for anyone adding queries: flags are
`BOOLEAN` (`TRUE`, `FALSE`, `NOT disabled`); a parameter that stands alone in an
expression needs a cast (`?1::bigint IS NULL`, the select list of an
`INSERT ... SELECT`); sorting that must match SQLite's byte order uses
`COLLATE "C"`; `INSERT OR REPLACE` became `ON CONFLICT ... DO UPDATE` with every
column; new ids come from `RETURNING id`; JSON in `details` is read with
`details::jsonb ->> 'key'`.

The server's tests need PostgreSQL (start it as in Testing With PostgreSQL;
without `WEMAILIT_TEST_DATABASE_URL` the tests that start a server through
`common::TempDir` fail and say how to start it, while `tests/pg_schema.rs` uses
`TestDb::or_skip` and prints `SKIPPED` unless `WEMAILIT_REQUIRE_PG=1`). Each test
server gets its own schema, created and migrated by the server itself (so every
test also tests the migrations) and dropped when the test's `TempDir` drops; the
first test schema of a run also drops leftovers older than six hours. Each test
server also gets a mail store schema of its own (`TempDir::mail_schema`; build
`ServerOptions` with `TempDir::options`, never `ServerOptions::new` alone, which
names the shared default `mail`), dropped after the server's schema.
`tests/pg_schema.rs` checks the migrations (also on a schema that does not exist
yet, and as a role without `CREATE` on the database that owns its schema), the
refusal of a schema or objects another role owns, the trigger rules, the write
lock between two servers and its isolation, the people cap under concurrent
sign-ins, audit pruning across id gaps, replacing a connection it cannot trust,
and the bounded wait for the connection. The role test creates a login role
named after its schema and drops it at the end.

### Mail Store On PostgreSQL

The mail engine's store (`crates/wemailit-core/src/store`) runs on SQLite (the
desktop app) or on PostgreSQL 18 behind the cargo feature `postgres` of
`wemailit-core` (which turns on `wemailit-sql/postgres`; the server enables it and
opens its mail store there, see Server Store On PostgreSQL). The desktop
app does not enable it, so its build has no PostgreSQL client (`cargo tree -p
wemailit-desktop -i postgres` finds nothing).

**Opening it.** `EngineOptions::new(StoreLocation::Postgres(config), secrets)`,
where `config` is a `wemailit_core::PgConfig` (re-exported from `wemailit-sql`)
with the schema set, normally `config.with_schema(wemailit_core::DEFAULT_MAIL_SCHEMA)`
(`mail`). The server's other store keeps its own schema (`server`); the two never
share one. Inside, `Store::open_postgres` opens the writer connection and
`Store::open_postgres_reader` the read-only ones. Like every PostgreSQL
connection of the adapter, these must not be opened or used on an async worker
thread; the engine already runs its store calls on the blocking pool.

**Schema and migrations** (`store/pg_schema.rs`, `store/pg.rs`). The schema has
the end state of the SQLite migrations in one baseline migration: the same
tables, columns, defaults, NOT NULL, keys, foreign keys with their ON DELETE,
CHECKs, the same index names, and the DAV totals triggers (in PL/pgSQL, with
`SET search_path FROM CURRENT`). A test (`postgres_schema_matches_the_sqlite_schema`)
compares the table names, each table's column names with NOT NULL, the foreign
keys with their ON DELETE, and that every SQLite index name exists on
PostgreSQL. It does not compare column defaults, CHECKs, column types or which
columns an index covers; those are kept equal by review. Deliberate
differences:

- Text columns are `COLLATE "C"`, so sorting and comparing is by bytes, as on
  SQLite. Where SQLite sorts with `COLLATE NOCASE` (folder names), PostgreSQL
  sorts by `lower(...)`, which for `"C"` text folds ASCII letters only, as
  `NOCASE` does.
- Flags are `SMALLINT` with `CHECK (x IN (0, 1))`; the adapter reads them as
  `bool`. Ids are identity columns.
- Four tables whose rows SQLite orders by `rowid` (`send_keys`,
  `recent_recipients`, `calendar_reminders`, `draft_sent_copies`) have a `seq`
  identity column for that.
- The search index is a table `message_search (message_id, doc tsvector)` with a
  GIN index, written by the store itself (below), not an FTS5 table and triggers.
- The version is a `schema_version` table, not `PRAGMA user_version`.

Opening follows the server store's rules: the schema name is checked before it
goes into SQL and may not be `public` or `information_schema`; the schema is
created only when it does not exist; an existing one is used only when the
connecting role owns it and everything in it; each migration runs in one
transaction under a lock for the schema; a schema newer than the engine is
refused, and a reader (or a writer connecting again) refuses a schema at another
version. **One engine per schema:** the writer holds a session advisory lock
(`wemailit.mail.instance/<schema>`) while it is connected. A writer that opens
waits up to `MAIL_INSTANCE_LOCK_WAIT` (3 s) for it, since the engine's own
previous writer session may still be closing when it connects again (it holds
the lock until PostgreSQL has ended it); after that it is refused with "in use
by another connection: another WeMailIt server, or a connection of this one
that is still closing" (`the_instance_lock_waits_a_moment_then_refuses`). A
schema that holds the server's own store (`server_settings`), or a
`schema_version` without the mail store's tables, is refused (see Server Store
On PostgreSQL, **Its own schema**). The database must be in UTF8 (Testing With
PostgreSQL), and the connection direct or through a session-mode pooler, never
a transaction-mode one.

**Writes and transactions.** Every write transaction of the store starts with
`store::sql::write_tx`: on PostgreSQL READ COMMITTED (whatever the database's
default says) plus the schema's write lock (`pg_advisory_xact_lock`, keyed on
`current_schema()`), so write transactions on one schema run one at a time, as
on SQLite. The lock wait is bounded by `MAIL_LOCK_TIMEOUT` (5 s; 60 s during
migrations), and `idle_in_transaction_session_timeout` is
`MAIL_IDLE_IN_TRANSACTION_TIMEOUT` (60 s). Single statements outside a
transaction (a sync outcome, a body's last use) run on the engine's one writer
connection, one call at a time.

**Connections.** The engine has one writer connection and a few readers
(`Readers`), as on SQLite. A PostgreSQL connection unused for 10 s is checked with
`SELECT 1` before it is used again; one that is closed, that the adapter could
not confirm ended a transaction (`is_broken`), or that a call left inside a
transaction is dropped and made again at the next call, and so is the writer's
session after a call panicked while holding it (on SQLite the open transaction
is rolled back and the connection used again). After a failed open, of the
writer or of a reader, calls fail at once for 2 s (`CONNECT_BACKOFF`) instead of
each waiting for the connect timeout, with the error of the failed open in
their message, so a lasting one (a refused schema, a wrong password) stays
visible. Store calls take their turn for the writer as futures (a one-permit
semaphore) and reads for a reader slot, so a slow database never parks
blocking-pool threads behind the store. A call waits there behind the other
calls of the same engine as patiently as on SQLite (where it waits for the
writer's mutex), at most `STORE_TURN_WAIT` (5 minutes), then fails as busy
("the mail store's database is busy"). It is that long because one call can
hold the writer for minutes by design (opening the store: migrating, then
indexing stored contacts and events again for up to two minutes each) and a
sync batch can take tens of seconds on a busy database: a 15 s bound failed
calls queued behind such a call although the database was working. Waiting
for the database itself keeps its short bounds: the schema's write lock
(`MAIL_LOCK_TIMEOUT`, 5 s, as SQLite's busy timeout), the connect timeout and
back-off, and TCP keepalive. Once the store has been opened, a read goes
straight to a reader connection without waiting for the writer. A SQLite
store is never replaced.

**SQL written once.** Most statements are the same text on both back ends. What
differs is in `store/sql.rs` only: `rowid` or `seq`, `LIMIT -1` or `LIMIT ALL`,
`COLLATE NOCASE` or `lower()`, `instr` or `strpos`/`position`, `json_each` or
`jsonb_array_elements_text`, `json_type` or `->`. The portable forms used
elsewhere: `SUM(CASE WHEN ... THEN 1 ELSE 0 END)` instead of summing a truth
value, `NULLS LAST` written out (SQLite sorts NULL first ascending, PostgreSQL
last), `IS NOT DISTINCT FROM` instead of `IS` with a value, a window
(`ROW_NUMBER`) instead of bare columns beside an aggregate, `(1 = 0)` instead of
a bare `0`, `CAST(? AS BIGINT)` where PostgreSQL could not tell a parameter's
type, and an alias on every subquery in `FROM`. Every statement is a round trip
on PostgreSQL, so bulk work goes in few statements: a list's members are
written in one statement on PostgreSQL (one JSON parameter read with
`json_to_recordset`; SQLite: 500 rows per statement), and the cards a list
names, the people its plain addresses match and the contacts named as
recipients are looked up 500 keys per statement. Text the store keeps in a
B-tree index that comes from a message (the normalised subject, `Message-ID`,
`In-Reply-To` and `References` ids) is cut to `PG_MAX_KEY_BYTES` (2,000 bytes)
on PostgreSQL, which refuses an index entry over 2,704 bytes; SQLite keeps it
whole (`messages_with_huge_ids_and_subjects_are_stored_and_threaded`).
U+0000 is replaced in JSON the store writes and PostgreSQL reads as `jsonb`
(`keywords_json`, calendar event `data` and `details`): JSON writes it as the
escape `\u0000`, which `jsonb` refuses, failing every query that reads the row
(`nul_text::clean_json`, test `nul_in_stored_json_never_reaches_a_jsonb_read`).

**Search.** On PostgreSQL the words are split in Rust (`search::tokens`), the same
way for stored text and for what a person types: each character lower-cased on
its own, accents removed from Latin letters, and a cut at every character that is
not a letter, digit, mark or private-use character (what SQLite's `unicode61`
tokenizer with `remove_diacritics 2` does). Each message's document
(`search::tsvector_text`) holds the tokens of the subject, the people and the
preview plus cached body text at their positions, one free position between those
three (so a phrase never runs from one into the next), and the account's lexeme
`#<id>`. The store writes it in the same transaction as every write that changes
those (new mail, a cached or evicted body, its text filled in later, a move);
rows that go take their document with them by the foreign key. A search is a
`tsquery` built from the tokens only, each token a quoted lexeme, bound as one
parameter: a word is the phrase of its tokens (`<->`), the last token of the last
word is a prefix (`:*`), the words and the searched accounts' lexemes are joined
with `&`. Nothing a person types can become `tsquery` syntax, and the search's
deadline and cancel work as on SQLite (`Conn::watch`). Results are ordered by date
on both back ends (no ranking). Where it differs from SQLite's FTS5, each pinned
by a test in `store/search_tests.rs`:

| Difference                                 | PostgreSQL                                                                                                                                                                                                                                                                                                                                                      | Test                                                                                                         |
| ------------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------ |
| Words over 2047 bytes                      | Not indexed; searching for one finds nothing (no error)                                                                                                                                                                                                                                                                                                         | `postgres_does_not_index_words_over_2047_bytes`                                                              |
| Positions past 16383                       | All 16383: single words found, phrases there not                                                                                                                                                                                                                                                                                                                | `postgres_phrases_past_position_16383_do_not_match`                                                          |
| A word more than 256 times in a message    | Only its first 256 places count for phrases                                                                                                                                                                                                                                                                                                                     | `postgres_keeps_the_first_256_places_of_a_word`                                                              |
| Long subject or people                     | Each column cut to its first 128 KiB (`MAX_INDEXED_COLUMN_BYTES`) before it is split into words; later words not found (SQLite indexes all)                                                                                                                                                                                                                     | `a_message_with_huge_headers_is_stored_and_found`, unit test `each_column_is_cut_before_it_is_tokenized`     |
| A message's document over the limit        | PostgreSQL refuses a `tsvector` over 1,048,575 bytes (measured on 18.7: each lexeme costs its bytes, plus, with positions, alignment to 2 bytes, 2 for the count and 2 per position; 104,857 distinct 5-byte words with one position fit, 104,858 fail at 1,048,580). The document is budgeted at 1,000,000 by that count; words or places past it are left out | unit test `tsvectors_stay_within_postgres_document_limit`, `a_message_with_huge_headers_is_stored_and_found` |
| A document refused anyway                  | Each batch's documents are written in a savepoint; if one is refused (data, limit or syntax errors), each is written alone and a refused one is replaced by the account lexeme only: the message is stored and listed, its words not found until it is written again (a warning is logged)                                                                      | `postgres_a_refused_search_document_never_fails_the_write`                                                   |
| Combining marks (Devanagari, Thai, Arabic) | Marks stay inside a word, so a search for the part of a word after a mark (`न्दी` in `हिन्दी`, `าว` in `ข่าว`, `ح` in `مَرْحَبًا`) finds nothing; SQLite's `unicode61` cuts at marks and finds it. Whole words, prefixes and phrases match on both                                                                                                                     | `words_with_combining_marks_are_searched`                                                                    |
| Prefix, punctuation, CJK                   | Same results as SQLite: a word is the phrase of its tokens, the last token a prefix, a CJK run one token                                                                                                                                                                                                                                                        | `postgres_prefix_and_phrases_follow_the_tokens`                                                              |
| Accents                                    | Removed from Latin letters only; Greek and Cyrillic keep theirs, a final sigma stays `ς`                                                                                                                                                                                                                                                                        | `postgres_accents_are_removed_from_latin_letters_only`                                                       |
| Query syntax                               | `!`, `&`, `\|`, `<->`, `:*`, quotes and `#` are plain text                                                                                                                                                                                                                                                                                                      | `postgres_query_syntax_is_never_tsquery_syntax`                                                              |
| Accounts                                   | Narrowed by `#<id>` lexemes, which no typed word gives                                                                                                                                                                                                                                                                                                          | `postgres_index_narrows_to_the_searched_accounts`                                                            |
| Attachment names                           | Not searched (on SQLite neither)                                                                                                                                                                                                                                                                                                                                | `attachment_names_are_not_searched`                                                                          |

**Tests.** The store's tests (`store/tests.rs`, `store/search_tests.rs`) make
their store with `test_store()`. Each module's `on_postgres!(...)` list runs the
listed tests a second time on PostgreSQL, each in a schema of its own
(`wemailit_sql::testing::TestDb`; see the schema pool below), as separate tests named
`...::postgres::<test>`: when `WEMAILIT_TEST_DATABASE_URL` is set, and failing
instead of printing `SKIPPED` when `WEMAILIT_REQUIRE_PG=1`. Only the tests that
open a SQLite file or migrate an old SQLite database are left out.

#### The Whole Engine Suite On PostgreSQL

`WEMAILIT_TEST_ENGINE_PG=1` also makes every engine that a test opens in memory
use a PostgreSQL schema of its own instead (`test_support::test_engines_on_postgres`;
the engine then also takes the PostgreSQL paths: the call gate, replacing the
session after a panic, the open back-off). It is a whole run of the engine's
tests on PostgreSQL, by hand or in the scheduled CI job
`rust:test-engine-on-postgres`:

```powershell
.\scripts\pg-test.ps1 env | Invoke-Expression
$env:WEMAILIT_REQUIRE_PG = '1'; $env:WEMAILIT_TEST_ENGINE_PG = '1'
cargo test -p wemailit-core --features postgres --lib -j 4
Remove-Item Env:WEMAILIT_TEST_ENGINE_PG
```

The feature must be named (`-p wemailit-core` alone builds without it; the
variable is then ignored). Tests that open a SQLite file, or that look at
SQLite-only behaviour, still use SQLite.

Test stores reuse migrated schemas (`test_support::pool`): creating and
migrating a schema (some 130 tables, indexes and their files) was about two
thirds of the whole suite's time on PostgreSQL, up to 40 s per store on a busy
machine, and starved the tests themselves. When a test store drops, its schema
is emptied (other sessions on it ended; each table that was written, the
schema version excepted, emptied: truncated when over 1 MiB, so no test
inherits earlier tests' dead rows, else its rows deleted, which creates no
files; planner statistics cleared; every sequence set back to its start; a new
store id comes at the next open) and the
process's next test
store opens it; one that cannot be emptied is dropped. Free schemas are named
`t…_mailpool`; each test process holds an advisory lock for its process id
while it runs, and the first test store of a later run drops the free schemas
of runs that ended (`pg-test.ps1 reset` drops every test schema).

### Importing An Old server.db

`AppState::open` calls `import::server::import_at_start` before the store is
opened (after `import::mail::check_paths`, so a link or an unreadable path at
`mail.db` stops the start before this import commits). With no `server.db` (and no
side file) in the data directory it removes any copy left in its scratch directories
and returns at once, without connecting. Otherwise, on a plain thread:

1. **One importer per schema.** It connects (a database not in `UTF8` is refused,
   `store::check_encoding`, also by `Db::open`) and takes a session advisory lock
   (`store::import_lock_key`: `wemailit.server.import/<schema>`), held until the
   rename is done and released when the connection closes, also on a crash.
   `store::wait_for_import_lock` polls `pg_try_advisory_lock` without a time limit
   and logs `another WeMailIt server is importing ...; waiting` every 30 s: a second
   server starting at once waits as long as the import takes, then finds it done. A
   session lock needs a direct connection (or a pooler in session mode); install.md
   says so. The session sets `idle_session_timeout = 0` (it sits idle while SQLite
   works), and `import::check_lock_held` asks `pg_locks` whether it still holds the
   lock after the copy, after the SQLite checks, after the old migrations and right
   before the transaction: a lost connection stops the import there with a plain
   message, before anything is written.
2. **Clear left-overs.** Under the lock, `import::sweep_scratch_in` removes the four
   names a copy can have (`server.db`, `-journal`, `-wal`, `-shm`, whoever made them)
   in each of this schema's scratch directories (`import::ScratchName`: the old fixed
   `import-tmp`, and `import-tmp-server-<schema>-<16 hex>`), and each directory when
   empty. It runs on every start path (also without a file, after an import and when
   the schema is in use); a copy that cannot be removed is a warning at every start.
   Nothing else is touched, another schema's directories included.
3. **Decide.** The schema holds server data (version table, version above 0) and an
   `import_log` row for `server.db`: the import is done; only the rename is finished
   or checked, and a `server.db` that is not the imported file (by SHA-256: the
   previous version ran on it again, or a backup was put back) **stops the start**
   with a message giving both ways out (move the file away to keep PostgreSQL's data,
   or empty the schema to import it again); the server never picks one. Server data
   without an `import_log` row: the file is ignored with a warning, as before. No
   server data and the file is there: import.
4. **Copy, never touch.** `Scratch::create_in` sweeps, then makes a directory with a
   name of its own for this run (`<prefix>-<16 random hex>`; `DirBuilder::create`
   fails on anything at the name, a link included; mode 0700 on Unix), so a scratch
   directory holding someone else's files is left alone with a warning and never used
   (a copy that cannot be removed still stops the import, naming its path).
   `import::check_free_space`
   refuses the copy when the data directory has less than twice the files plus 64 MiB
   free (`statvfs` on Unix; on Windows the free space is not read without unsafe code,
   so nothing is checked there). The file and its `-journal` and
   `-wal` are copied byte for byte into it, hashing the main file (SHA-256). Each is
   opened without following links (`O_NOFOLLOW | O_NONBLOCK` on Unix,
   `FILE_FLAG_OPEN_REPARSE_POINT` on Windows) and checked on the handle: a regular
   file, one name only (a hard link is refused), and the same file (device and inode,
   or volume serial and file index) as when first looked at. Size, modification time
   and identity are compared before and after; at most the first size plus one byte is
   read, so a growing file is refused instead of filling the disk. The main file and
   its side files together may hold at most `Limits::file_bytes` (1 GiB). SQLite never
   opens the original: opening it, even read-only, could roll back a hot journal,
   replay a WAL or create a `-shm`. For the same reason an old server that is still
   running and idle cannot be detected (SQLite's locks are only seen by opening the
   file); install.md says so in bold. A copied `-journal` whose trailer names a
   super-journal is refused before SQLite opens the copy
   (`import::refuse_super_journal`): playing it back, SQLite deletes the named file.
   SQLite 3.54 does so only for a super-journal-shaped name whose file lists this
   journal (`tests/import.rs`, `sqlite_deletes_the_file_a_hot_journal_names`), but
   WeMailIt never attached a database, so such a journal is never honest.
5. **Open the copy safely** (`import::open_copy`), before anything in it runs:
   `SQLITE_DBCONFIG_DEFENSIVE` on, `trusted_schema` off, triggers and views off
   (`SQLITE_DBCONFIG_ENABLE_TRIGGER`/`_VIEW`; `CREATE`/`DROP TRIGGER` in the old
   migrations still work, and no old migration relies on a trigger firing), the FTS3
   tokenizer off; SQLite's limits low (value length twice `Limits::value_bytes`, SQL
   1 MiB, 200 columns, expression depth 100, 10 compound selects, 50 000 VDBE
   operations, 16 function arguments, no attached database, `LIKE` pattern 100,
   trigger depth 1, no worker threads); `temp_store = MEMORY` (no temporary file
   outside the owner-only directory), `mmap_size = 0`, `cell_size_check = ON`; and a
   progress handler that interrupts SQLite once `Limits::sqlite_time` (2 minutes;
   `WEMAILIT_IMPORT_SQLITE_MINUTES` sets it) is spent. The budget covers opening (a hot journal or WAL is applied to the copy
   here), the structure check, `quick_check`, the old migrations and the column and
   size checks; it is turned off for reading the rows, when only plain tables are
   left and the time is bounded by the file size.
6. **Check the structure** (`import::check_structure`) against
   `legacy_sqlite::schema_at(user_version)`, the schema the old migrations make on an
   empty in-memory database at the file's version: plain tables only (root page above
   0, `CREATE TABLE`, no generated or hidden columns in the old server's tables); every
   index and trigger exactly the old server's (name, table and SQL text; SQLite's own
   unique indexes allowed); no view, no virtual table, none of SQLite's own tables but
   `sqlite_sequence`. Tables the old server did not make are counted, never read.
   Names from the file are never shown. Then `PRAGMA quick_check` and
   `legacy_sqlite::migrate`.
7. **Check the source** (`import::check_source`): every table of the fixed list
   `import::server::TABLES` is a real table (`type = 'table'`, root page above 0)
   with exactly the described columns, and `pragma_foreign_key_check` finds nothing;
   `import::check_value_sizes`: no text or blob above its column's limit
   (`Column::max_bytes`, at most `Limits::value_bytes`, 16 MiB; `octet_length` reads
   the size from the record header without loading the value), naming table, column
   and `rowid`; `import::check_id_range`: no id, `rowid` that fills a `seq` column or
   `sqlite_sequence` high-water mark above `MAX_IMPORTED_ID` (2^62), so every
   sequence can still hand out ids after the import.
8. **One transaction** under the migrations' lock: `prepare_schema` (create or check
   ownership, version table), the version re-checked under the lock (above 0 means a
   program that does not take the import lock set the schema up meanwhile: the import
   is refused, never `Ignored` next to an unimported file), the baseline's tables,
   every row of every table in foreign-key order (`import::copy_table`), the sequences
   (`import::reset_sequences`), the baseline's indexes and triggers (created after the
   load, so `sso_person_created` cannot delete invitations while people are loaded),
   the verification of every table (`import::verify_table`), the later migrations, the
   schema version rows, and the `import_log` row; then the commit. A commit that fails
   because the connection was lost is reported as "may or may not have been saved;
   start again" (the next start finds the `import_log` row or imports anew), any other
   failure as "nothing was changed". The run's scratch copy is removed afterwards.
9. **Rename after the commit** (`import::finish_renames`): `server.db` becomes
   `server.db.imported-<UTC time, YYYYMMDDTHHMMSSZ>` in the same directory, then its
   `-journal`, `-wal` and `-shm` follow with the same suffixes, so SQLite still pairs
   them if someone opens the renamed file. The record's names are checked first
   (`import::check_record_names`: `source` is `server.db`, `renamed_to` exactly that
   pattern; a changed record moves nothing and is a warning). A file at the old name is
   renamed only when its SHA-256 matches the record. A rename never replaces a file:
   it is a hard link under the new name (which fails when the name is taken) and then
   the removal of the old name; when the new name already holds the same bytes (a
   crash between the two), only the old name is removed. A taken new name is a
   warning, nothing is deleted. On Unix the renamed files are made owner-only. A failed
   rename is a warning: the server starts and tries again at the next start. On a file
   system without hard links (the link fails with anything but "exists" or "not
   found"), `rename_no_replace` checks that nothing, not even a dangling link, is at
   the new name and renames in place (a short window remains in which a file someone
   else puts at that exact name would be replaced). Once the file has its new name,
   later starts only look at the old name and never hash the file again.

**Setting up a schema waits for an import.** `store::migrate` (from `Db::open`) takes
the same import lock while it sets up a schema that is not in use yet, and releases it
afterwards. A server without `server.db` that shares the schema (another data
directory) therefore waits until an import into it is done and then starts on the
imported data, instead of making an empty schema next to the file being imported.
Lock order is always the import lock, then the migrations' transaction lock.

How values cross (`import::copy_table`): SQL names come only from the fixed list,
checked as lowercase identifiers and quoted, never from the file. Rows are read in
`rowid` order (the table's own B-tree order: no sort, so a table of any size streams
with bounded memory) and inserted in multi-row `INSERT`s inside a savepoint: at most 200 rows, and
sent early once the values reach 8 MiB (checked after each row, so a batch can pass
8 MiB by one row of at most 16 MiB per value). The values are bound by reference, not
copied. When a batch fails, its rows are tried one by one to name the first that
PostgreSQL refuses (by its SQLite `rowid`, with the SQLSTATE and the constraint name).
Every value is checked against its column's kind first: integers stay 64-bit (the
extremes included), 0/1 become `BOOLEAN` (anything else is refused), blobs become
`BYTEA` byte for byte (empty stays empty), NULL stays NULL and an empty string stays
empty, text must be valid UTF-8 without U+0000 (these are the server's own values, so a
NUL means a damaged file and the import is refused, naming the table, column and row,
never the value), and `rowid` fills the `seq` columns of `sessions`,
`pending_sign_ins` and `trusted_browsers`. Ids are kept. Each identity sequence is set
to the largest loaded value, and for `audit_log` (`AUTOINCREMENT`) at least SQLite's
high-water mark in `sqlite_sequence`, so no id is ever handed out twice; an empty
table's sequence starts at 1. The two one-row tables the baseline already fills
(`setup_state`, `two_step_settings`) are replaced on conflict of `id`.

Errors: SQLite's own messages are never shown (`import::sqlite` renders a class and
the result code): for a failed constraint they quote the file's constraint names and
CHECK expressions. Table, column and row are added where known.

Verification: each table is read back from PostgreSQL (in no particular order) and
must give the same row count and the same digest as the rows written: the digest is
the sum of each row's SHA-256 (over every value: a kind tag, a length and the bytes;
flags as 0/1), in four wrapping 64-bit lanes, so it does not depend on the order of
the rows and neither side sorts. It is taken of the values as written (after the
mail store's changes, see [Importing An Old mail.db](#importing-an-old-maildb)). A
difference rolls everything back. Foreign keys and unique constraints are checked by PostgreSQL as
the rows arrive.

`import_log` (made by the import, not by a migration; a fresh schema has none; its
shape is frozen):
`source`, `source_bytes`, `source_sha256` (of the file as found), `legacy_version`
(its SQLite version before its own migrations), `tables` (JSON row counts),
`renamed_to`, `finished_at`. Written in the import's transaction, it is the marker:
present means "imported, never again"; its `renamed_to` is the name to finish.

| A crash or failure...                                       | Leaves                                                            | Next start                                            |
| ----------------------------------------------------------- | ----------------------------------------------------------------- | ----------------------------------------------------- |
| before the transaction (copy, SQLite checks)                | schema empty, file untouched, maybe a scratch copy                | removes the old copy, imports                         |
| inside the transaction (any table, sequences, verification) | rollback: schema empty, file untouched                            | imports from scratch                                  |
| the connection lost during the commit                       | either of the rows above or below                                 | imports, or finds the record and renames              |
| after the commit, before the copy's removal                 | schema complete, a scratch copy                                   | removes the copy (on every path)                      |
| after the commit, before the rename                         | schema complete with `import_log`, file at its old name           | renames (if the SHA-256 matches); never imports again |
| between the hard link and the removal of the old name       | both names, same file                                             | removes the old name                                  |
| between the main file's rename and its side files'          | schema complete, `server.db` renamed, side files at the old names | renames the side files                                |
| after the renames                                           | done                                                              | the reminder only                                     |

The reminder (`import::server::remind`, after the store opened): while the renamed
file is there, the start-up log names it; from 30 days after the import on, as a
warning that it still holds password hashes, sealed mail passwords and authenticator
secrets. WeMailIt never deletes it.

The mail store import (`import::mail`, see
[Importing An Old mail.db](#importing-an-old-maildb)) uses the same module.
`import_log` lives in each schema, keyed by source file name.

Not built: a dry-run command (the plan has none); a `COPY`-based load (the server's
tables are small; for `mail.db` binary `COPY` through the adapter may be worth it).
The later PostgreSQL migrations run through `wemailit_sql::apply_migration` (one
migration and its version row), the same step `store::migrate` and the engine's
`migrate` use; both imports call `wemailit_sql::apply_after_baseline` inside their
transaction (tested by `the_later_migrations_run_after_the_baseline` in
`wemailit_core::store::import_desc`). The server's import runs them after the load
(`server.db` holds the baseline's data; migration 2, People And Devices, then makes
its tables on the imported people). The mail import runs them right after the
baseline's tables, before the load: the copy was brought to the last SQLite version,
whose rows already have the last PostgreSQL shape (SQLite 23 = PostgreSQL 2
`image_senders`, SQLite 24 = PostgreSQL 3 `contact_deleted.is_list` and
`contact_list_undo`); `the_later_migrations_only_make_things` keeps every later
engine migration to new tables, columns and indexes so that order stays right.
`contact_list_undo` rows are copied like every other table (the engine offers only
those younger than `LIST_UNDO_SECS`, so imported ones are normally inert, and drops
them at its next change). `import_log` stays outside the migration list
on purpose: it is made by the import only, a fresh schema never has one, its shape is
frozen, and emptying the schema forgets it with the data.

Windows: the scratch directory and the renamed files keep the data directory's
permissions (owner-only is set on Unix only); install.md tells administrators to keep
that directory readable by administrators only. The test fault points
(`Fault`, `ImportOptions::fault`) are `#[doc(hidden)]` fields set only by tests;
`ImportOptions::default()`, which the server uses, never sets one.

Tests (`tests/import.rs`, PostgreSQL required): the table list against both schemas
(SQLite types against `Kind`, primary keys against `key`, `AUTOINCREMENT`, the
baseline's default rows against `replaces_on`); every row identical from the latest
schema (edge values in every table), from schemas 3 and 6, and every version 0 (a
zero-byte file) to the last; changes still in a WAL; a hot rollback journal rolled
back on the copy (the half-done change does not arrive, the journal is renamed with
the file); sequences continue; triggers in force afterwards; a failure after several
tables and just before the commit, a crash after the commit, and one between the
renames, each followed by a restart; two importers at once (both seen waiting); a
fresh schema waiting for an import; a schema in use ignores the file; a changed file
after an import stops the start; the rename never replaces a file and finishes a half
rename; a changed import record moves nothing; scratch copies removed on every start
path, with a warning at each start while one cannot be removed; a scratch directory
holding other files; NUL, invalid UTF-8, a flag of 2, a value a PostgreSQL CHECK
refuses, a view (also an endless one in place of `users`), unknown and changed
triggers (also an endless one), a virtual table, an endless CHECK stopped by the time
budget, a value and a file above the limits, a hard-linked file (and a symbolic link
on Unix), an injected column name, a newer version, a non-database file and a
directory are all refused with nothing changed and the import lock released; SQLite's
message naming a constraint from the file is not shown; and the whole server on
imported data: no setup code, the old session works, the administrator signs in with
password and two-step code, a person with their password. "Without connecting" is
checked against an address where nothing listens. A subscriber captures every log
line of the test binary, and no fixture value may appear in a log or an error; log
checks count only lines naming the test's own path or schema.

### Importing An Old mail.db

`AppState::open` calls `import::mail::import_at_start` after the server's own store
is open (and after the `server.db` import) and before `Engine::open`. It follows the
`server.db` import step for step (one importer per schema, left-overs cleared, copy
never touch, the copy opened safely, the structure and source checked, one
transaction, the rename after the commit, the reminder), with these differences.

**Where things are.** The scratch directory is `import-tmp-mail-<schema>-<16 hex>`,
new for each run (the old fixed `import-tmp-mail` is still swept; a copy one import
left never blocks the other, and two mail schemas on one data directory never remove
each other's copy). The session advisory lock is
`wemailit.mail.import/<schema>`; inside it, the transaction takes the engine's own
migration lock (`wemailit.mail.migrate/<schema>`, `mail_import::migrate_lock_key`),
so an engine setting the same schema up waits for the import to end, and an engine
that set it up first makes the import stop with "another program set the mail
store's database schema up". Lock order: the import lock, then the migration lock;
the engine's one-instance lock is taken only by `Engine::open`, after the import has
released both, so a second server waiting for the import never holds anything the
first needs. The engine's own `migrate` does not wait for the mail import lock (as
`store::migrate` does for `server.db`): an engine without `mail.db` on the same
schema while another server imports is a misconfiguration (one server per mail
schema); it waits on the migration lock (up to its 60 s) and then opens the imported
store or fails. The `import_log` row for `mail.db` is in the mail schema, written in
the import's transaction: emptying the mail schema (`DROP SCHEMA mail CASCADE`)
forgets the import with the mail, which is what "use the file instead" needs.

**The table description** comes from the engine: `wemailit_core::mail_import`
(feature `postgres`; `store/import_desc.rs`) lists the 23 tables both stores have,
parents first, each column in PostgreSQL's order with a `Kind` that says how a value
becomes what the PostgreSQL store writes. `the_table_list_matches_both_schemas` checks
it against the engine's SQLite migrations (names, types, primary keys,
`AUTOINCREMENT`) and the PostgreSQL baseline (names, order, types, `COLLATE "C"`,
identity columns, primary keys). `import::mail::tables` turns it into
`import::Table` values (`Fix` on each text column).

**The search index.** SQLite's FTS5 table `message_search`, its view
`message_search_source`, its shadow tables (`message_search_data`, `_idx`,
`_config`, `_docsize`, `_content`) and its six triggers are accepted only exactly as
the engine's own migrations made them at the file's version
(`check_structure_with` with `mail_import::is_sqlite_search_object`: a virtual table
or a view is allowed only under such a name and only when it equals the reference
entry, kind, name, table and SQL text) and are never read: views and triggers are
off on the copy, the FTS5 table is never queried (so its module never runs on the
file's data), the whole-file `quick_check` is replaced by a `quick_check` per table of
the engine's (which would otherwise check the FTS5 table through its module), and the
copy is brought up to date with `mail_import::import_sqlite_migrations`: the engine's
migrations with 4 reduced to adding `message_bodies.search_text` and 5 to nothing
(`the_import_migrations_match_the_engines_without_search` proves they make the same
tables, columns and indexes from every version). In PostgreSQL every message's
search document is written by `mail_import::rebuild_search` (the store's own
`refresh_search`, from `search::tsvector_text`) in rounds by id, each ending at 500
messages or at 32 MiB of the text a document is made from (subject, address lists,
preview, body text; at least one message), whichever comes first, inside the
import's transaction, after all rows are in; the count of documents must
equal the count of messages.

**What changes on the way** (each as the PostgreSQL store writes it; the digest is
taken of the values as written):

| Column kind   | Tables and columns                                                                             | Change                                                                                                                                                                       |
| ------------- | ---------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `Flag`        | every yes/no column                                                                            | 0 or 1 stays (`SMALLINT` with a `CHECK`); anything else refuses the import with table, column and row                                                                        |
| `Text`        | every other text column                                                                        | U+0000 becomes U+FFFD (`nul_text::clean_str`, what the engine does where text enters)                                                                                        |
| `Json`        | `messages.keywords_json`, `from_json`, `to_json`, `cc_json`; `calendar_events.data`, `details` | as `Text`, then `\u0000` escapes in strings and keys become U+FFFD (`nul_text::clean_json`; a value is written again only when it had one; text that does not parse is kept) |
| `Key`         | `messages.message_id_header`, `message_refs.ref`, `conversations.subject_key`                  | as `Text`, then cut to 2000 bytes at a character boundary (`PG_MAX_KEY_BYTES`, where the store cuts)                                                                         |
| `KeyList`     | `messages.in_reply_to_json`, `references_json`                                                 | as `Json`, then, when an id is longer than 2000 bytes, each id cut and the list written again as the store serialises it                                                     |
| `Rowid`       | `seq` of `send_keys`, `recent_recipients`, `calendar_reminders`, `draft_sent_copies`           | SQLite's `rowid` (the order the store trims and lists by)                                                                                                                    |
| `Int`, `Blob` | the rest                                                                                       | as they are                                                                                                                                                                  |

Besides: `dav_collections.item_count` and `item_bytes` are counted again on the copy
from its items before the rows are read (PostgreSQL's triggers keep them from then
on; the copy's migrations run with triggers off, so items they dropped are still in
the old totals); the baseline's own `meta` rows are deleted and the file's copied
(its `store_id` stays, and its re-index flags, so the engine re-indexes exactly what
the old one would have); the identity sequences go past the loaded ids and SQLite's
high-water marks (`AUTOINCREMENT` tables). `config_json`, `report_json`,
`sent_copy_json` and `calendar_settings.settings` are `Text`: the engine never reads
them as `jsonb` and writes them from its own values. Not handled, as the store would
not handle them either: two references of one message that are equal after the cut
stay two rows (`message_refs` has no unique key); a NUL cleaning that makes two
unique keys equal is refused with the table and row.

**Indexed text that is not cut.** A PostgreSQL B-tree entry holds at most about 2,700
bytes on 8 KiB pages (`index row size exceeds btree maximum`), less the key's other
columns; a value that does not compress fails above it. The text columns that are a
whole key and are not `Key` (`mail_import::INDEXED_TEXT_COLUMNS`, 22 of them;
`the_indexed_text_columns_are_listed` checks the list against the PostgreSQL schema)
are not crafted when long: an older engine kept DAV hrefs up to 4,096 bytes and folder
paths of any length. Most of the list is short by the engine's own rules (owner ids,
kinds, `meta.key`, `send_keys.key`, 32-character event keys, contact uid and file keys
of at most 255 characters, draft and message ids). The long ones are limited now to
`MAX_INDEXED_TEXT_BYTES` (2,000) on both back ends: `dav::MAX_HREF_BYTES` is 2,000,
checked on the href and on the resolved path (`dav_collections.href_key`,
`dav_items.href_key`), a longer `folders.path` is left out of the folder list, a
longer `address_key` is left out of `contact_emails` and `recent_recipients`
(`image_senders` takes at most 320 bytes already), and `contacts::name_key` is cut at
2,000 bytes on both the stored and the compared side (`contact_index.name_key`). The
import refuses an older row
with such a value before the load (`import::mail::check_indexed_text`), naming the
table, column and `rowid` and the way on (delete that row from a backup copy with
`sqlite3`, foreign keys on, or move `mail.db` away).

**Large files.** Every table is read in `rowid` order and written in batches (a batch
ends at 200 rows, or with the row that takes it to 8 MiB or past it, so one batch is
at most 8 MiB plus one row), so memory stays bounded whatever the size; the digest needs no
sort on either side. A heartbeat thread logs `still importing the old mail store`
with the step, the table and the rows so far (never a value) at least every 30 s,
also while PostgreSQL runs one long statement. One info line per table gives its rows
and bytes. Limits (`ImportOptions::default`), generous but bounded: a file of at most
256 GiB with its side files (a server caches up to 512 MiB of bodies per mailbox by
default; this leaves room for hundreds of mailboxes at the largest setting); one
value of at most 256 MiB (`mail_import::MAX_VALUE_BYTES`, the IMAP response limit,
the largest body the engine can have cached); SQLite's checks and the old migrations
10 minutes plus 1 minute per GiB of the file, at most 6 hours (`sqlite_time`; the
reading of plain tables after the checks is bounded by the file's size instead).
`WEMAILIT_IMPORT_SQLITE_MINUTES` (1 to 1440, `import::StartOptions::sqlite_minutes`)
replaces the base of both imports' budgets (here the 10 minutes; the per-GiB part
stays, and the cap is then the larger of 6 hours and that base); unset keeps the
defaults.

**Both files, or one** (`import::check_old_files`, `import/start.rs`, called in
`AppState::open` after the `mail.db` path check and before the `server.db` import):
when exactly one of `server.db` and `mail.db` is in the data directory, its own store
is not in use (so it would be imported) and the other file's store is not in use
either, the start is refused before either import commits, changing nothing, with a
message naming the missing file and what to do: importing one alone would set the
other store up empty and the missing file could never be imported. It connects only
in that case. `WEMAILIT_IMPORT_WITHOUT` (`mail.db` or `server.db`,
`import::StartOptions::without`, parsed in `config.rs`) states that the named file
really does not exist; it is refused when that file is there. With only `mail.db` and
the opt-out, a warning says there are no people and First Time Setup will be offered
(the setup code then follows in the log as on any first start). Tests in
`tests/mail_import.rs`: only `server.db`, only `mail.db` (no setup code), neither,
both (`both_old_files_are_imported_in_one_start`), each opt-out, and the opt-out
naming a file that is there.

**Crash table** (as for `server.db`, in the mail schema):

| Stops at                                                                                                | Leaves                                                       | Next start                                                                                            |
| ------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------ | ----------------------------------------------------------------------------------------------------- |
| before the transaction (copy, checks, the copy's migrations)                                            | mail schema empty, `mail.db` untouched, maybe a scratch copy | removes the copy, imports                                                                             |
| inside the transaction (any table, the search documents, indexes, verification, just before the commit) | rollback: mail schema empty, file untouched                  | imports from scratch                                                                                  |
| the connection lost during the commit                                                                   | either row above or below                                    | imports, or finds the record and renames                                                              |
| after the commit, before the copy's removal                                                             | mail complete, a copy                                        | removes the copy                                                                                      |
| after the commit, before the rename                                                                     | mail complete with `import_log`, `mail.db` at its old name   | renames (if the SHA-256 matches); never imports again                                                 |
| between the main file's rename and its side files'                                                      | `mail.db` renamed, side files at the old names               | renames the side files                                                                                |
| a different `mail.db` later (going back, a restored backup)                                             | mail complete, another file at the old name                  | refuses to start, names both ways out (move the file away, or empty the mail schema), changes nothing |

A mail import failure never undoes the `server.db` import of the same start: that one
committed first. The server refuses to start without its mail store.

Tests (`tests/mail_import.rs`, PostgreSQL required; core: `store::import_desc` tests
with `--features postgres`): every row of every table from the last schema with edge
values (extremes, NULLs, empty and every-byte blobs, U+0000 in text and in JSON, raw
and escaped, keys longer than 2000 bytes, `rowid`s out of order, deleted ids above
the kept ones, wrong item totals) arrives as the store writes it, compared as sets of
rows, with the sequences, search documents, schema version and record; every old
version 0 to 22, with the items old migrations drop and their totals; a WAL; a hot
journal; a failure after several tables, during the search documents and before the
commit, a crash after the commit and between the renames; a different file after an
import; two servers at once; a schema in use; both old files in one start, and a
failed mail import keeping the server's; a view, unknown and changed triggers, the
search index's view and FTS5 table changed, a virtual table, an endless CHECK stopped
by the time budget, a value and a file above the limits, a non-database, a directory,
a newer version, a hard link (and a symbolic link on Unix); and two round trips
through the API (mail with accents, a cached body, a draft, contacts with a list, a
calendar series): a store the SQLite engine itself wrote (the server opens its store
in a SQLite file through the test-only `TestHooks::with_sqlite_store`, never in a
release build), which becomes `mail.db` and is imported at the next start, every
table compared with the file's rows; and a PostgreSQL store exported to `mail.db`,
the schema emptied, the server restarted. In both, every folder, conversation, body,
search (accents, phrases), contact, list, calendar and the draft read the same.
Vacation Reply is not in the store (it is the mail server's Sieve script). No
fixture value and no mailbox password may appear in a log or an error, and the
import's own lines carry no address, subject, body, contact or event text. Some
values the store writes are also spelled out by hand in
`every_row_arrives_as_the_postgresql_store_writes_it` (U+FFFD in text and JSON, the
cut of a key at a character boundary), so the check does not rest only on the
import's own cleaning functions. Also: a lost connection (the session ended by the
server) and a lost lock before the load, a schema set up meanwhile (its own message,
without "the schema is still empty"), an indexed text too long for PostgreSQL (named
by table, column and row), the mail import's own rename branches (new name taken,
changed record, a rename that fails and the next start that finishes it), a side file
whose new name is taken (`TargetTaken`, warned with both paths), and "without
connecting" checked against an address where nothing listens. In the core:
`the_later_migrations_only_make_things` (an allow-list of statement kinds: `CREATE
TABLE`, `CREATE [UNIQUE] INDEX`, `ALTER TABLE … ADD COLUMN` with one action; nothing
the baseline names), `the_later_steps_match_by_content` (each SQLite migration from 23
on adds exactly the tables, columns and named indexes its PostgreSQL migration adds)
and `the_indexed_text_columns_are_listed`.

**Renames that stay undone.** `finish_renames` looks at sizes first: a file at the
old name whose size differs from the recorded `source_bytes` is another file
(`DifferentFile`) without being read, and a new name held by a file of another size
or modification time is taken (`TargetTaken`) without reading either; only a file
that could be the imported one is hashed. A side file whose new name is taken stays,
with a warning naming both paths, and the outcome is `TargetTaken`.

### Signatures And Templates

Settings → Signatures, Settings → Templates and the composer's Signature and Templates
menus (`design/mockups/signatures-templates.html`, decisions D1–D29; the user guide is
[signatures-templates.md](signatures-templates.md)).

- **Storage** (`crates/wemailit-core/src/store/signatures.rs`, one implementation for
  both databases): SQLite migration 33 and PostgreSQL migration 12 (twins, checked by
  `the_later_steps_match_by_content`). Tables `signatures` (owner, name unique per owner
  among the kept ones, format `rich`/`plain`, body, `removed_at`), `signature_pictures`
  (bytes as stored after cleaning), `signature_defaults` (account and address, the
  address left empty for now, D3; `new_signature_id`, `replies_signature_id`; a removed
  signature's defaults read as none while it is removed), `signature_settings`
  (`dash_line`, per owner),
  `templates` (owner, optional account for For, subject, HTML, `removed_at`) and
  `template_files` (bytes, content type, optional Content-ID for a picture of the text).
  Kept by WeMailIt only: never as drafts or in a mail folder (D21), never in browser
  storage (D24); each linked desktop app keeps its own (D25).
- **Rules** (`crates/wemailit-core/src/signatures.rs`): limits D13 (50 signatures, names
  of 60 characters unique without case, 10,000 characters, 3 pictures, 512 KB) and D23
  (200 templates, names of 80, 50,000 characters, 5 files and 10 MB per template, 100 MB
  per owner); the HTML is cleaned with the composer's allow-list on every save (the
  answer's `cleaned` says what went), only `cid:` pictures that the request carries are
  kept; pictures are checked by their bytes (PNG, JPEG, GIF, WebP; never SVG), their
  size and dimensions, and their metadata is removed. Removed items are kept 30 days,
  then forgotten (D26, the approved exception); a restored signature is the default
  it was again.
- **Routes** (`crates/wemailit-server/src/api/signatures.rs`) and the desktop commands
  (`apps/desktop/src-tauri/src/commands/signatures.rs`) answer the same; see the command
  table above. Every route checks the owner first (another person's id answers as an
  unknown one), the saves look the item up before reading the body, and template files
  are only answered as base64 inside JSON (`nosniff`), never with their own type.
- **Web** (`web/src/api/signatures.ts`, `SignatureStore`): the HTTP client and the
  desktop client make one each (`keptOn` says where). The composer keeps the signature
  apart from the text (`web/src/compose/signatureModel.ts`): the editor's model has no
  place for a marked block, so the saved HTML puts it back as
  `<div data-wemailit-signature="">` (bare: the signature's name is private) and a
  reopened draft is split there. The engine's message writer removes the marker, with
  any value, from every message that is sent (`signatures::without_signature_marker`,
  in `compose::build`); only a saved draft keeps it.
- Template files of an active type (HTML, XML, SVG, scripts, `message/*`,
  `multipart/*`) are stored as `application/octet-stream`.

### People And Devices

Administration · People and Devices (`design/mockups/people-and-devices.html`,
the 23 approved decisions): block a person, add a person from a Mailcow mailbox,
and lock, unlock or unlink linked desktop apps. The desktop side of linking is
in [desktop-link.md](desktop-link.md).

- **Tables** (migration `PEOPLE_AND_DEVICES` in `store_pg_schema.rs`):
  `person_states` (one row per person: last activity, `blocked_at`, `blocked_by`,
  the Mailcow sign-in state and its failure); `devices` (one per linked app, the token's SHA-256 only,
  unique; lock and unlink are timestamps, never a delete) and
  `device_link_requests` (the poll token's SHA-256 only; the code is never
  stored; `wrong_codes` counts wrong codes typed). `person_states.mailcow_sign_in`
  also has `block_pending` / `allow_pending`: "asked, outcome not known".
  Store functions are in `store/people.rs`.
- **Routes** (`api/people.rs`, `api/devices.rs`, tags `admin` for the administrator
  routes, `account` for `GET /account/devices` and `devices` for the rest):
  - administrator only: `GET /admin/people`, `GET /admin/people/{userId}`,
    `POST /admin/people` (Add Person from a mailbox),
    `POST /admin/people/{userId}/block | unblock`,
    `POST /admin/people/{userId}/mailcow/block | allow`, `GET /admin/devices`,
    `POST /admin/devices/{deviceId}/lock | unlock | unlink`;
  - a signed-in person: `GET /account/devices` (own list, read-only),
    `GET /device-links/{requestId}`, `POST .../approve | deny`;
  - public, limited per address: `POST /device-links`,
    `POST /device-links/{requestId}/poll`;
  - device token (`Access::Device`): `POST /device/check-in`,
    `POST /device/sign-in-requests`.
- **Rules.** Every admin route checks the administrator role on the server,
  and refuses the recovery sign-in (`403`), except `GET /admin/people`,
  `GET /admin/people/{userId}` and Unblock (an administrator can always recover
  another person's account, 2026-12-05). From a recovery session Unblock always needs
  a fresh Confirm It Is You, refuses yourself (`409`) and audits
  `fromRecoverySignIn`.
  Block, Unblock and the Mailcow calls need a fresh Confirm It Is You when the
  administrator has two-step verification on (`403 confirm_required`; the page
  asks only when the server does). Every
  read-decide-write runs in `store::write_tx`. There is no separate
  last-administrator rule: the transaction checks that the actor is still an
  active administrator and refuses blocking yourself (`409 conflict`), so the
  one who blocks always remains, and of two administrators blocking each other
  only the first succeeds (the other is signed out). Blocking a blocked person
  again is `409` unless the Mailcow block is asked too, which is recorded as
  `person.mailcow_block_asked`. A link request is collected once. Mailcow
  changes are made one at a time per person: Block Person never waits for the
  person's lock (busy: the Mailcow half is reported not done, `busy`), Try
  Again and Allow wait at most 5 s (`409` after). A request waits for Mailcow
  at most 20 s (10 s per call), and the answer's Mailcow reads at most 5 s more,
  under the server's 30 s limit. Allow in
  Mailcow only lifts a block WeMailIt made. Lock and Unlock are `409` while a
  device waits to unlink. The every-minute housekeeping (and start-up) deletes
  link requests a day after they expire. Block ends the person's sessions, refuses
  sign-in and Mailbox Login (it sets `users.disabled`, whose existing trigger
  removes saved mail passwords, pending sign-ins and trusted browsers), drops
  the mailbox passwords waiting in memory for those pending sign-ins at once
  (`sweep_deferred_mailboxes`), and locks their devices at the next request.
  People are never deleted.
- **Linking** (owner-approved change to decision 18, 2026-11-30): the browser
  page never shows the code; the person types the code their app shows, and
  `approve` takes `{ "code" }`, derives the code again inside its write
  transaction and compares it in constant time. A wrong code is `422`
  (`code`/`wrong_code`, "That code does not match the one in your app."),
  counted per request and audited (`device.link_wrong_code`); the fifth cancels
  the request (`denied`). Wrong codes are also limited per person (their own
  scope `device_wrong_codes`, keyed by the person). Approve and Cancel re-read the person and their session inside
  the transaction, so a Block that commits after the session guard is never
  undone by a late approval. The page states "Only continue if you started this
  on your own computer just now. Linking gives that app access as you." and
  shows the computer name as reported by the app.
- **Devices.** Only an `active` check-in stores the name, platform, version and
  account count; a locked, blocked or unlinking app cannot rename itself.
  Check-in reads the device state first and never refuses a valid token because
  of its body: bad details are ignored, shortened or clamped and listed in
  `adjustedDetails`. An
  unlinked app's token is told `unlinked` with no person. Unknown device tokens
  are counted per address (`device_token_failures_ip`, `429` past it). Poll and
  device tokens are `IssuedSecret` / `SecretString`: `[redacted]` in `Debug`,
  zeroed on drop.
- **Mailcow** (`mailcow_control.rs`): the `MailcowControl` trait (read the
  mailboxes, block or allow sign-in with `active: 2`, which keeps mail
  delivered). The real one is `mailcow::people::PeopleMailcow`, the adapter onto
  Mailcow control's client (see "For People" under Mailcow Control); until
  Mailcow control is set up it answers `not_set_up`, and Block Person still
  blocks WeMailIt sign-in and says so. `NotSetUp` remains as a stub, and tests
  inject `tests/common/mailcow_fake.rs` through `ServerOptions::people_mailcow`.
  The Mailcow routes pass Mailcow control's change gate (`gate_change`: changes
  on, key present, Confirm It Is You once per session), then Mailcow's status:
  nothing is sent unless it is `changes_allowed` (`canBlock` is true only
  then; `not_answering`, also when WeMailIt's own database could not be read,
  refuses). **Mailcow never stops the WeMailIt block**: when Block Person asks
  for WeMailIt sign-in and the Mailcow half is refused (a gate code, a refused
  status, the person's lock busy, or Confirm It Is You for Mailcow missing),
  WeMailIt sign-in is still blocked and `outcome` reports the Mailcow half
  `failed` with its class (`person.mailcow_block_failed`); asked alone, the
  Mailcow block answers the refusal. A Mailcow block is not instant: open sessions
  stay, and Mailcow may accept a cached sign-in for about 5 minutes.
  **Changes outlive their request**: the Mailcow step is written as pending,
  with its "asked" row (`person.blocked` / `person.mailcow_block_asked` /
  `person.mailcow_allow_asked`, `mailcow: asked`), in the transaction that
  decides it; then "ask Mailcow, record the outcome" runs as its own task
  (`mailcow_control::ChangeTasks`), so a dropped request or a client that goes
  away never cuts a change off after it may have been sent: the outcome row is
  written and a `401` is counted for the refused-key guard. The request waits
  for the task within its budget and otherwise answers `running` (the outcome
  appears shortly). A task waits at most 15 s for the mailbox's lock, so its
  worst case is 60 s; server shutdown waits that long for running tasks, then
  abandons them (the person stays "asked, outcome not known", with Try Again).
  A timeout (`not_answering`) is recorded as not
  known (`person.mailcow_block_unknown`, outcome `unknown`), never as failed.
  The answer re-reads Mailcow's status, so a key refused during the change
  shows at once (`key_refused`, `canBlock: false`).
  Only failure classes are stored, never Mailcow's text: `not_set_up`,
  `read_only`, `not_answering`, `unreachable`, `refused`, `key_refused`,
  `no_such_mailbox`, `turned_off`, `busy`, `confirm_required`; a key Mailcow
  refuses is also its own state, `key_refused`. These `person.*` rows are the
  only audit record of a sign-in change made from People. Block Person
  withdraws the mailbox's open Reset Password links in its own transaction,
  with the Mailcow box (`sign_in_blocked`) or without it (`person_blocked`), so
  a blocked person cannot set a mailbox password through an older link.
  Mailcow mailboxes are matched to people without regard to case, in the local
  part as well as the domain. `person_states.mailcow_sign_in` is what WeMailIt
  last did from People; a change made on Administration · Mailcow or in Mailcow
  itself is not followed there (the panel says so; the Mailcow column reads
  Mailcow live).
- **Audit**: `person.blocked`, `person.unblocked`, `person.mailcow_blocked`,
  `person.mailcow_allowed`, `person.mailcow_block_failed`,
  `person.mailcow_allow_failed`, `person.mailcow_block_unknown`,
  `person.mailcow_allow_unknown`, `person.mailcow_block_asked`,
  `person.mailcow_allow_asked`, `person.added`,
  `device.link_approved`, `device.link_cancelled`, `device.link_wrong_code`,
  `device.link_cancelled_wrong_codes`,
  `device.linked`, `device.signed_in_again`, `device.locked`, `device.unlocked`,
  `device.unlinked`, `device.checked_in_after_lock`, `device.unlink_delivered`.
  No token, code or hash is ever written there.
- **Limits** (`throttle.rs`): link requests and polls per client address,
  unknown device tokens per address, requests per device, link lookups,
  approvals and cancels per person, wrong link codes per person.
- **Web**: `web/src/admin/PeoplePage.tsx`, `DevicesPage.tsx`,
  `PeopleDialogs.tsx`, `DeviceDialogs.tsx`, `LinkDevicePage.tsx` (the
  `/link-device` page) and `LinkedDevicesCard.tsx` (on Account Security); the
  client is `HttpPeopleClient` in `api/http.ts`, the fake `api/fakePeople.ts`.
- **Link Mailbox and single sign-on self-link** (decisions 3, 4, 20 to 23):
  `src/api/links.rs` (routes `/account/mailbox*`, `/account/sign-in-methods`,
  `/account/sso/{providerId}/link|unlink`), `src/store/links.rs` (migration 4,
  table `mail_account_links`: an unlinked account is hidden through
  `OwnerHandle::without_accounts` in the engine, its cache kept), the return of a
  self-link in `src/api/oidc.rs` (`finish_self_link`, a flow with `link` set is
  bound to the starting session and browser), and the mail scope of a single
  sign-on session in `src/api/mail.rs` (`MailScope::SingleSignOn`, only with a
  linked mailbox that has a saved password). Rules and answers:
  [Linking Your Own Mailbox](sign-in.md#linking-your-own-mailbox) and
  [Linking Single Sign-On Yourself](sign-in.md#linking-single-sign-on-yourself).
  Web: `web/src/settings/MailAccountsPage.tsx`, `SignInMethodsPage.tsx` and
  `AccountNav.tsx`; the fake is `api/fakeLinks.ts`. Tests: `tests/link_mailbox.rs`,
  the self-link section of `tests/sso.rs`, the two page tests and the contract test.
- **Not done yet**: more than one linked mailbox per person. (Administration · Mailcow
  is described under Mailcow Control; the desktop side of linking under Desktop Server
  Link.)

Tests: `tests/people.rs` and `tests/devices.rs` (against PostgreSQL) check every
route as anonymous, an ordinary person, an administrator, a blocked person and
the wrong person, the races (two administrators blocking each other, approve
against cancel, two Mailcow changes at once), the housekeeping, the audit rows, and that only hashes are stored; `web/src/admin/PeoplePage.test.tsx` and
`DevicesPage.test.tsx` cover the mockup's screen states.

### Mail Filters: Sieve And ManageSieve

Mail filters (`design/mockups/filters.html`, user page [Filters](filters.md)): the
engine's Sieve rules and ManageSieve client, the filters service built on them
(`filters.rs`), Apply To Mail Already Here (`filter_apply.rs`), the server routes
(`api/filters.rs`), the desktop commands `mail_filters`, `mail_save_filters`,
`mail_apply_filter` and `account_set_filter_server`, and Settings → Filters in the web
client (`web/src/settings/FiltersPage.tsx`, `RuleEditor.tsx`, `FilterDialogs.tsx`,
`ApplyRuleDialog.tsx`, `CreateRuleDialog.tsx`, `filtersModel.ts`). The vacation reply
shares the script and the version; see [Vacation Reply](#vacation-reply).

| File                      | What it does                                                                                                                                                               |
| ------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `filters.rs`              | The filters service: `OwnerHandle::filters` and `save_filters`, the version, the save flow (below).                                                                        |
| `sieve/model.rs`          | `Rule`, `Condition`, `Action`: exactly what the rule editor offers.                                                                                                        |
| `sieve/writer.rs`         | `validate_rules`, `write_script`, `write_section`.                                                                                                                         |
| `sieve/reader.rs`         | `read_script`: `Ours(rules)` or `MadeElsewhere { script, reason }`.                                                                                                        |
| `managesieve/wire.rs`     | RFC 5804 framing: atoms, quoted strings, literals, with limits.                                                                                                            |
| `managesieve/mod.rs`      | `ManageSieveConnector` and `ManageSieveSession`.                                                                                                                           |
| `managesieve/fake.rs`     | The in-process fake ManageSieve server for tests.                                                                                                                          |
| `filter_tests.rs`         | Tests of the filters service against the fake (see **Tests** below).                                                                                                       |
| `filter_apply.rs`         | Apply To Mail Already Here: `OwnerHandle::apply_filter_rule`, checking a rule on the stored Inbox messages and changing them with `set_flags` and `move_messages` (below). |
| `filter_apply_tests.rs`   | Its tests, against the fake IMAP server.                                                                                                                                   |
| `api/filters.rs` (server) | `GET` and `PUT /mail/accounts/{accountId}/filters` and `POST …/filters/apply`: wire types, limits, validation, outcomes (module docs).                                     |

- **Script format 1.** First line `# WeMailIt filters, format 1. …`, then the `require`
  line, then the rules between `# --- BEGIN WeMailIt rules ---` and
  `# --- END WeMailIt rules ---`. Each rule is preceded by `# wemailit:rule {json}`
  holding the whole rule. CRLF line endings.
- **Reading back.** The reader is not a Sieve parser: it takes the rules from the JSON
  lines, writes them again and accepts the script only if the text is identical (CRLF
  and LF count as the same). Anything else, including a WeMailIt script someone edited,
  is `MadeElsewhere` and comes back as the caller's own bytes. An empty or blank
  script is `ScriptReading::Nothing` and may be overwritten; one with only comments is
  made elsewhere. A newer format number is `Elsewhere::NewerFormat` and must not be
  overwritten; `OlderFormat` is for formats a later reader can no longer read.
- **Format stability.** Within one format version, the writer's output for rules that
  were valid before must never change, and validation may only get looser; anything
  else needs a new `FORMAT_VERSION`, and the reader keeps reading the old formats.
  `format_1_output_for_existing_rules_never_changes` and
  `the_stored_json_shape_is_stable` guard it.
- **Rules made elsewhere: read-only, by decision.** The filters service shows such a
  script as it is and never edits, replaces, merges or imports it (`SaveOutcome::ReadOnly`).
  `sieve::Elsewhere` gives the reason and `write_section_with` still returns WeMailIt's
  marked block on its own, but nothing uses it for a merge. A consequence: one line
  another tool adds to WeMailIt's own script makes the whole script `Changed`, and a
  WeMailIt section inside a larger script is wholly read-only.
- **No injection.** User text is only ever a Sieve quoted string (`\` and `"` escaped);
  control characters are refused in every field; Begins With and Ends With escape `*`,
  `?` and `\`; `variables` and `encoded-character` are never required. Folder names
  must be decoded UTF-8 (`Folder::name`), never IMAP's modified UTF-7: a name that
  decodes to non-ASCII as modified UTF-7 is refused (`Problem::EncodedFolder`).
  Forwarding addresses must be an ASCII dot-atom at a host name (letters, digits,
  hyphens, at least one dot; international domains in `xn--` form), so no invisible
  or bidi character can hide in one.
- **Inserting a section elsewhere.** In a script that requires `variables` or
  `encoded-character`, `${…}` in a string expands. `SieveSection::check_host_requires`
  refuses (`WriteError::WouldExpand`) when the host requires either and some user text
  contains `${`; a future merge must call it.
- **Case.** Text conditions ignore case for ASCII only (`i;ascii-casemap`) unless the
  writer is given `WriteOptions::for_server(extensions)` on a server that offers
  `comparator-i;unicode-casemap`; then every text test carries
  `:comparator "i;unicode-casemap"` and the script requires it. The reader accepts
  both shapes.
- **Forward limit.** `forward_limit_warning(rules, caps.max_redirects)` warns when more
  enabled rules forward than the server's `MAXREDIRECTS`: if one message matches more
  `redirect`s than that, Pigeonhole fails the script at run time and cancels all its
  actions for the message. A warning for the page, not a write error.
- **Has An Attachment** is `anyof` a Content-Disposition `filename` and a Content-Type
  `name` parameter (`header :mime :anychild :param`, RFC 5703). Written from the RFC,
  not yet tried on Pigeonhole.
- **ManageSieve.** Implicit TLS or STARTTLS only; `TransportSecurity::None` is refused
  before connecting, and so is a server that does not offer STARTTLS. Capabilities
  from before STARTTLS are discarded and read again over TLS (servers from before
  RFC 5804 that do not re-send them are not supported; Pigeonhole does). Sign-in is
  `AUTHENTICATE "PLAIN"` with the initial response; a user name or password with NUL
  is refused before anything is sent, and a server challenge is cancelled with `"*"`
  at once. The password stays in zeroized buffers and never reaches logs or errors.
  A script the server refuses (`PUTSCRIPT`, `CHECKSCRIPT`: `NO` without a code, or a
  `QUOTA` code) is `ScriptVerdict::Rejected` with the server's message (control
  characters removed, line breaks kept, cut at 600 characters); a `NO` with another
  code (`TRYLATER`, `NONEXISTENT`, `ACTIVE`, …) is `Error::CommandFailed`. The client
  never deletes, renames or activates a script on its own.
- **Limits.** Line 16 KiB, quoted string 4 KiB, script literal 1 MiB
  (`managesieve::MAX_SCRIPT_BYTES`), other literals 64 KiB, 2 000 lines per reply,
  20 s per read, 60 s per command (plus 1 s per 32 KiB sent). The writer produces at
  most 512 KiB and 500 rules. The session counts as broken from before a command is
  written until its completion is parsed, so after a framing error, a timeout, or a
  command future dropped half way (a caller's timeout), every later command fails
  instead of reading the leftover reply. Data that arrives before a command is sent
  also breaks it.
- **Connect policy.** The bare `ManageSieveConnector` still goes through the ordinary
  policy, which allows only the standard mail ports, and takes no connection permit
  itself. The filters service does not use that path: it uses
  `ConnectPolicy::check_managesieve` (see **Filters service** below), so an
  administrator does not have to allow 4190.
- **Filters service** (`filters.rs`, `OwnerHandle::filters` and `save_filters`).
  - **Connection.** The account's saved IMAP user name and password, its filter server
    (`AccountConfig::filter_server`: the account's own `filters` setting, else its IMAP
    host on 4190), STARTTLS required, one of the owner's connection permits held for the whole
    call, and a 120 second budget (`FILTERS_TIME`; tests shorten it with
    `Engine::with_sieve_time`). One save of an account runs at a time: a second save
    meanwhile is `ErrorCode::Busy` (`mail_busy`). Reads are not serialised; a read or a
    save is also `Busy` when the owner's connection limits are reached, and the
    messages say so (a read: too many connections; a save: being saved, or too many
    connections). `check_managesieve` requires the port to be exactly
    4190 (`DEFAULT_PORT`; 4190 is not in `STANDARD_MAIL_PORTS`), the host to be exactly
    the account's IMAP host, and that IMAP endpoint (host and port) to be allowed
    itself; the addresses are then vetted as for the IMAP endpoint. Nothing else may
    use the port and ManageSieve may go nowhere else.
  - **A filter server of its own** (`AccountConfig::filters: Option<FilterServer>`,
    `OwnerHandle::set_filter_server`; absent in older account files, and a setting equal
    to the IMAP host on 4190 is stored as none). It is checked exactly as a mail server
    endpoint the person entered (`check_managesieve` with `custom`:
    `check_endpoint_port`, then every address with `check_endpoint_address` on that
    port), so on the `server` preset only the standard mail ports and what the
    administrator allowed pass, private and loopback addresses only where allowed, and
    4190 or a custom port is never added to `STANDARD_MAIL_PORTS`. A port the policy
    refuses is `InvalidInput` on `filters.port` when it is set. STARTTLS and the
    certificate checks are unchanged. **Server:** people cannot set it. The admin's Mail
    Server **Sieve Host** (`MailServer::Other.sieve_host`, `mail_filter_server`) gives
    every Mailbox Login account that host on 4190, allowed in the connect policy as a
    StartTls endpoint; `add_mailbox` sets it on the account at sign-in, from the Mail
    Server read when the mailbox is stored (`current_account_config`; a sign-in whose
    IMAP or SMTP server is no longer the Mail Server's stores nothing), storing the
    password before the filter server so the account never points at a newly set host
    while holding the previously stored password. Changing it is
    handled like re-pointing the mail server (`put_mail_server`): Confirm It Is You while
    Mailbox Login uses the Mail Server, the stored mail passwords verified at the old
    servers are deleted (`withdraw_old_trust`, audited as `mail.trust_withdrawn` with
    `filterServerChanged`), and the account follows at the next sign-in. **Desktop:**
    `account_set_filter_server {accountId, server: {host, port} | null}` (Server Settings
    → Filters (ManageSieve)) validates like an endpoint (`server.host`, `server.port`),
    asks the native `ServerConfirm` first when the host changes (`HostChange.filters`;
    declined: `409 conflict`), contacts nothing, and keeps the saved password and the
    downloaded mail, as a new IMAP host in Server Settings does on the desktop. It holds
    the one check slot (`check_slot`), so only one native confirmation is open at a time
    (a second meanwhile is `mail_busy`). A new IMAP host (`update_servers`) resets the
    account's filter server to none (the default), and the confirmation lists that move
    (`HostChange::between`). `update_servers` and `set_filter_server` each read the
    account and write it in the same store call (the writer), changing only their own
    fields, so neither undoes the other; `set_filter_server` refuses (busy) if the IMAP
    host changed after it checked.
  - **Show Sieve Code.** `FiltersView.code[i]` is the stored text of rule `i`
    (`sieve::rule_code`: its `# wemailit:rule` line and its Sieve, as written in the
    script), empty for rules made elsewhere. The web client shows it in a `<pre>` as
    text, never as HTML.
  - **No filter service is a state, not an error.** Nothing listening on 4190, an answer
    that is not ManageSieve, a timeout or no STARTTLS is `FiltersState::Unavailable`
    (`is_unavailable`); a name that does not resolve, a certificate that does not
    verify and a connect policy refusal are errors. A sign-in refused although IMAP
    works is `FiltersState::SignInRefused`.
  - **Version.** SHA-256 in hex of the active script's name, a NUL byte and its content;
    `none` when no script is active. Clients keep it opaque and send it back (at most
    128 characters, `MAX_VERSION_CHARS`).
  - **Reading.** `LISTSCRIPTS`, `GETSCRIPT` of the active one, `sieve::read_script`: no
    active script, or an active `wemailit` or `wemailit-previous` that is empty or
    WeMailIt's own, is `FilterContent::Editable`; anything else is `MadeElsewhere` with
    its reason, its text (at most 512 KiB, else `None`) and `forwards_mail`. An active
    script with **any other name** is always `MadeElsewhere`: `NotWeMailIt` when it is
    empty, `Changed` when it holds byte-exact WeMailIt rules (copied or renamed),
    otherwise its reader reason. `forwards_mail` comes from a small tokeniser
    (`seems_to_forward`): `redirect`, `notify`, `enotify` or `include` as a word of code,
    outside `#` and `/* */` comments, quoted strings and `text:` multi-line strings. An
    active script whose name has a control character or is over 256 bytes is a
    filter-service failure (`ServerRejected`, `502 filter_service_failed`), not an
    input error. `attachments` is whether the server offers `mime`; `max_redirects` is
    its `MAXREDIRECTS`, and `forward_limit` the warning for editable rules read from the
    server (a save can no longer exceed it, see **Limits**).
  - **Limits.** Per rule at most 50 conditions (`too_many_conditions` on
    `rules[i].conditions`) and 50 actions (`too_many_actions` on `rules[i].actions`);
    per script at most 20 enabled forwarding rules (`MAX_FORWARDS`), or the server's
    `MAXREDIRECTS` when smaller (`too_many_forwards` on the Forward To of each rule past
    the limit, `sieve::forward_problems`). `validate_rules` checks 20 before connecting;
    the save checks `MAXREDIRECTS` once connected (`SaveOutcome::Invalid`, still `422`).
    Rules whose script would be over 512 KiB are `ErrorCode::TooLarge` with field
    `sieve::SCRIPT_FIELD` (`filters.script`), answered as `422 script_too_large` on
    `rules`, never as "Use at most 500 rules" (checked with the default options before
    connecting, and with the server's once connected).
  - **Save flow.** Validate the rules and the script's size (before any connection) →
    read the active script again; a version that is not the one sent is
    `ChangedElsewhere`, a script made elsewhere (any other name included) is `ReadOnly`
    → more enabled forwards than `MAXREDIRECTS` is `Invalid` → extensions the rules need
    and the server lacks is `MissingExtensions` → write the script and run the host
    `require` check → rules identical to the active `wemailit` write nothing (`Saved`) →
    an inactive `wemailit` that is not WeMailIt's is `NameTaken("wemailit")` → when
    there are rules to keep, a `wemailit-previous` that is not WeMailIt's is
    `NameTaken("wemailit-previous")` → `CHECKSCRIPT` when offered → `HAVESPACE` for the
    scripts to write (`NoSpace`) → `LISTSCRIPTS` and `GETSCRIPT` of the active script
    once more; any difference is `ChangedElsewhere` → **`PUTSCRIPT wemailit`** (refused:
    `NotAccepted { quota }`, nothing has changed, the previous version untouched) →
    **`SETACTIVE wemailit`** unless it is already active → **`PUTSCRIPT
wemailit-previous`** with the rules that were in effect before (the active
    `wemailit`'s content; nothing when the active script was empty or there was none,
    and nothing to write when `wemailit-previous` itself was active, since it already is
    that copy; an inactive old `wemailit` is never kept). A failure of that last step is
    still `Saved`, with `previous_not_kept` (`warnings: true` on the wire). An error after
    the first `PUTSCRIPT` (`SETACTIVE` refused, a lost connection, the time limit) may
    leave the new script stored but not active: the client loads the filters again.
    `Saved` also carries `replaced`, the rules in effect before as read in that save (for
    the audit log).
  - **The `SETACTIVE` rule.** `SETACTIVE wemailit` is sent only when there is no active
    script or the active one is `wemailit` or WeMailIt's own `wemailit-previous`. An
    active script of any other name is never deactivated, even when it is empty or holds
    WeMailIt's rules: it is read-only (above). The design mockup says WeMailIt never
    switches the active script; the code switches only from no script or its own.
  - **No `DELETESCRIPT`.** The client has no such command. The only scripts replaced are
    WeMailIt's own `wemailit` and `wemailit-previous`.
  - **A race remains.** ManageSieve has no compare-and-swap. The second read right
    before the first write narrows the window to that one round trip; a change made
    elsewhere within it is overwritten.
  - **Audit log (server).** A save that stored rules records, compared with `replaced`,
    `mail.filter_forward_added` for each forward that is new, has another address
    (`address_changed`, with `previousAddress`) or was switched on, and
    `mail.filter_forward_removed` for each one removed or switched off, matched by rule
    id (`api/filters.rs` `forward_changes`, written by
    `MailAccess::audit_filter_forwards` in one transaction). Each entry has the actor
    (person id and address), the client address and `details` `{account, method
(local_accounts or mailbox_login), rule, address, change}`. An unchanged save or one
    that wrote nothing records nothing. The save and these entries run in a task of
    their own that the handler awaits, so a client that goes away cannot leave a
    forward saved but not recorded; a save that timed out in the engine (it may have
    reached the mail server) records each forward that is on as
    `mail.filter_forward_unknown` (change `outcome_unknown`). A failure to write the entries is logged as an
    error; the answer stays `saved`, since the rules are already live. The desktop app
    has no audit log.
  - **Error wording.** `Error::ManageSieve` wraps the session's error. Its log text and
    the client message carry no server text (`sieve_summary`; a refused sign-in or
    command shows only its kind, command and response code), and read "the mail server's
    filter service (ManageSieve)", never IMAP. Over the API: `filter_service_failed`
    (`502`, `504` for a timeout), `mail_busy`, and `mail_authentication_failed` when no
    password is saved.
- **Apply To Mail Already Here** (`filter_apply.rs`, `OwnerHandle::apply_filter_rule(account,
rule, mode)`). The rule need not be saved. It is checked on the messages stored for
  the account's Inbox (at most `SCAN_LIMIT`, 50 000, the newest), never with IMAP SEARCH:
  From, To Or Cc, Subject, Size and Has An Attachment, compared as `i;ascii-casemap`
  and Sieve's `:matches`. A Header is not stored, so a rule with one is
  `ApplyOutcome::CannotCheck` before anything changes. `Count` only counts.
  `Apply` changes at most `EngineLimits::max_action_messages` (1 000) messages, newest
  matching first (the rest are `remaining`), with the mail window's own
  `move_messages` (Move To Folder; Delete is a move to Trash, never `\Deleted` or
  `EXPUNGE` of its own) and `set_flags` (Mark Read, Flag; without a move, messages
  already so are skipped). Forward To and Copy To Folder are never applied
  (`not_applied`), so nothing is sent. A rule with nothing left to do is
  `NothingToApply`; a Move To folder that does not exist, or Delete when the account has
  no Trash, is `FolderMissing` (`missingFolder`: the folder the rule names) before
  anything is read or changed. **Order:** the move first (`move_messages` fails only
  when nothing changed on the server, so an error then means nothing changed), then the
  flags on the moved copies (`ActionResult::moved_to`), or in Inbox without a move. A
  flag failure after the move is a result, not an error: those messages are counted in
  `partly_changed` (and `failed`), as are moved messages whose copy the server did not
  name (no `COPYUID`); a failure of a flags-only change counts what the store then
  holds. The result counts `total`, `scanned`, `matched`, `changed`, `failed`,
  `remaining` and `partly_changed`.
  **Cost bounds:** only the columns a rule tests are read (`Store::apply_candidates`);
  the rule is compiled once (`filter_apply::Matcher`); each text compared (an address,
  a subject) is cut to `MAX_COMPARE_CHARS` (1 000) characters; Contains and each
  `*`-free piece of a pattern use a bit-parallel (shift-and) search, linear in the
  text, and a pattern is matched piece by piece, leftmost (no backtracking). The check
  runs on the blocking pool and stops after `EngineLimits::apply_scan_time`
  (`SCAN_TIME`, 10 s): `Error::Busy`, nothing changed. One count or apply per owner at
  a time and `SCANS_ENGINE_WIDE` (4) in the engine (`FilterApplyClaim`), counting
  included; both refusals are `Error::Busy`.
- **Routes** (`api/filters.rs`, tag `mail`; mail access, so another person's account is
  `404`, and a recovery or single sign-on session is `403`):

  | Route                                           | Body                                                                                                                   | Result                                                                                                                                                                                                                                                                                            |
  | ----------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
  | `GET /mail/accounts/{accountId}/filters`        | none                                                                                                                   | `FiltersView`: `status` (`ready`, `unavailable`, `sign_in_refused`, the last two with `200`), `host`, `version`, `editable`, `rules`, `madeElsewhere`, `scripts`, `attachments`, `maxRedirects`, `forwardLimit`, `limits`                                                                         |
  | `PUT /mail/accounts/{accountId}/filters`        | `{version, rules}` (CSRF; at most 1 MiB, `payload_too_large`)                                                          | `FiltersSaveResult`: `outcome` (`saved`, `changed_elsewhere`, `read_only`, `missing_extensions`, `not_accepted`, `no_space`, `name_taken`, `unavailable`, `sign_in_refused`), `filters` (when saved), `warnings`, `missingExtensions`, `overQuota`, `scriptName`                                  |
  | `POST /mail/accounts/{accountId}/filters/apply` | `FilterApplyRequest` `{mode: count or apply, rule}` (CSRF; at most 256 KiB, `payload_too_large`; unknown fields `400`) | `FilterApplyResult`: `outcome` (`counted`, `applied`, `cannot_check`, `nothing_to_apply`, `folder_missing`), `folderId`, `folderName`, `total`, `scanned`, `matched`, `changed`, `failed`, `remaining`, `partlyChanged`, `cap`, `notApplied` (`forward_to`, `copy_to`), `header`, `missingFolder` |

  `FiltersView` also has `port` (the filter server's port), `customServer` (the account
  has a filter server of its own) and `code` (Show Sieve Code, one entry per rule).
  Apply requests count towards `Policies::mail_filter_apply`, 20 a minute per person,
  before the account is looked at; `apply` (not `count`) also counts towards
  `Policies::mail_action` (120 a minute) and takes one of the person's mail action slots
  (`mail_busy` while another change runs). The engine's busy refusals (another count or
  apply of the person, too many in the engine, the 10 s check limit) are `429
mail_busy`, nothing changed. An `apply` with outcome `applied` is audited as
  `mail.filter_applied` (`MailAccess::audit_filter_apply`): the person, the client's
  address, `account`, `method`, `target` (`trash`, `folder` or `flags_only`) and
  `matched`, `changed`, `failed`, `partlyChanged`, `remaining`; never the rule's text
  or folder names. A failed audit write is logged; the answer still says what changed. A bad rule is `422
validation_failed` with fields under `rule` (`rule.conditions[0]`); no Inbox yet is
  `422` on `rule` with code `no_inbox`; a refused sign-in is `mail_authentication_failed`
  (`password_rejected`).

  Every request counts towards `Policies::mail_filters`, 30 a minute per person, before
  the account is looked at (with the vacation reply's saves; its reads have their own
  window, see [Vacation Reply](#vacation-reply)). A save sends the whole list, at most 500 rules. A bad rule is
  `422 validation_failed` with one field error per problem (`rules[2].conditions[0]`,
  `rules[0].actions[1]`, code such as `bad_address`), before any connection; a missing
  or over-long `version` is `422` on `version`. Refusals by the mail server are
  outcomes with `200`, never its text. Rules are `FilterRule` (`id`, `name`, `enabled`,
  `match` `all` or `any`, `conditions`, `actions`, `stop`), field for field the
  engine's `sieve::Rule`; unknown fields are `400`.

- **Desktop commands** (`mail_filters {accountId}` and `mail_save_filters {accountId,
request: {version, rules}}`): the same shapes and the same 30 a minute window;
  `mail_apply_filter {accountId, request: {mode, rule}}`: the same shapes as the route,
  its own window of 20 a minute (`Policy::filter_apply`), arguments at most 256 KiB, and
  `apply` runs in a task of its own holding an action slot (as `mail_move`);
  `account_set_filter_server` (above). See [Desktop Mail Commands](#desktop-mail-commands).
- **Web client.** A rule is dragged by its handle with pointer events (mouse, pen,
  touch; `touch-action: none` on the handle, a 4 px threshold, the drop line from the
  rows' boxes); the drop calls the same `move()` as Alt+Up/Down, so it goes through the
  one save queue. Create Rule From This Message (`CreateRuleDialog.tsx`) gets the
  filters client from `FiltersClientContext` (`App.tsx`; none for sample data), reads
  the filters and folders, and on Create reads them again and saves
  `[...rules, newRule]` on top of that version. Apply To Mail Already Here
  (`ApplyRuleDialog.tsx`) counts, then applies on confirmation. Vacation Reply has its
  own page (below).
- **Tests.** `cargo test -p wemailit-core sieve` runs the writer and reader tests
  (golden output for the mockup's rules, validation, injection attempts, generated
  round trips checked with a small Sieve lexer) and the client tests (hostile servers
  over an in-memory stream, and every command against the fake over TLS and STARTTLS).
  `cargo test -p wemailit-core filter` runs `filter_tests.rs`: the service against the
  fake ManageSieve server (read states, every save outcome, the previous script, no
  `DELETESCRIPT`, the port policy). `cargo test -p wemailit-server --test filters` runs
  `tests/filters.rs`: the routes over a real server, a fake mail server and a fake
  ManageSieve server (access, CSRF, validation, rate limit, outcomes, the forward
  limit, Apply To Mail Already Here, and a new Sieve Host handled like a re-pointed
  mail server). `cargo test -p wemailit-core filter_apply` runs the apply tests (each
  condition kind, the cap, Forward To not applied, Delete as a move to Trash); the
  custom filter server tests are in `filter_tests.rs` and `config.rs`. The desktop
  `account_commands` test `a_new_filter_host_is_confirmed_first_and_nothing_is_contacted`
  covers `account_set_filter_server`. Both reach the fake through the test-only `TestHooks::with_sieve_port(port)`
  (feature `test-support`; refused in release builds): the filter service is then asked
  on that port instead of 4190, and the host is still the account's own with every
  other check applying. The server's shared mail fake points it at a closed port, so
  other tests see "no filter service". Not yet tried against a real Dovecot/Mailcow
  server, nor the attachment test (`mime`) on Pigeonhole.

### Vacation Reply

The out-of-office reply (`design/mockups/vacation-reply.html`, user page
[Vacation Reply](vacation-reply.md)) is a block in WeMailIt's own filter script, so it
uses the filters' ManageSieve client, script names (`wemailit`, `wemailit-previous`),
save flow and version (one SHA-256 of the script: saving the filters or the reply
changes it for both).

| File                                                      | What it does                                                                                                                                                                                                                  |
| --------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `crates/wemailit-core/src/sieve/vacation.rs`              | `Vacation`, the limits, `prepare` / `prepare_keeping` / `precheck` / `check_fields` / `validate_vacation`, `day_offsets`, `write_vacation`, and `read_foreign` (a best-effort reading of a reply in a script made elsewhere). |
| `crates/wemailit-core/src/vacation.rs`                    | The service: `OwnerHandle::vacation` and `save_vacation`, read, compare, write on top of the filters' script.                                                                                                                 |
| `crates/wemailit-server/src/api/vacation.rs`              | `GET` / `PUT /mail/accounts/{accountId}/vacation`, the views, the audit events.                                                                                                                                               |
| `apps/desktop/src-tauri/src/commands/vacation.rs`         | `mail_vacation {accountId}` and `mail_save_vacation {accountId, request}`.                                                                                                                                                    |
| `web/src/settings/VacationPage.tsx`, `vacationModel.ts`   | Settings → Vacation Reply and its pure functions (checks, dates, words).                                                                                                                                                      |
| `web/src/settings/vacationSummary.ts`, `VacationBars.tsx` | The mail window's bar, the status bar line, the Settings tag, Turn Off with a 10 s Undo.                                                                                                                                      |

- **The script.** The block is written first in WeMailIt's section, before every rule,
  so a rule that moves or stops a message cannot hide it from the reply. It is a
  comment line `# wemailit:vacation {json}` (the reply as JSON, which escapes every
  control character) and one `if allof (…) { vacation :days N :subject "…" :addresses
[…] text: … . ; }`. `require` gains `vacation`, and `date` and `relational` only when
  there are dates. A script with a vacation block is format 2 (`# WeMailIt filters,
format 2.`), so an older WeMailIt shows it read-only as newer and never drops it.
- **Never answered.** The tests, in order: `false` when switched off (the text stays and
  never runs), `currentdate :zone "+HHMM" :value "ge"/"le" "date" "YYYY-MM-DD"` for the
  first and last day, then one test per header, so that **any one** of them stops the
  reply (RFC 5228: `exists` with a list is true only when _all_ the headers exist, so
  `not exists ["list-id", "list-unsubscribe"]` would answer a message with only one of
  them): `not exists "list-id"`, `not exists "list-unsubscribe"`, `not header :is
"precedence" ["bulk", "list", "junk"]`, `Auto-Submitted` absent or `no`, `not header
:contains "x-auto-response-suppress" ["all", "oof", "autoreply"]` (Exchange's), `not
header :is ["x-spam-flag", "x-spam"] "yes"`, `not header :matches "x-spam-status"
"yes*"` (SpamAssassin's `Yes, score=…`), `not header :contains "content-type"
"multipart/report"` (bounces and receipts), and `not address :localpart :is "from"`
  the never-answered local parts (`no-reply`, `noreply`, `do-not-reply`, `donotreply`,
  `mailer-daemon`, `postmaster`). The header and list tests match any of their keys, so
  one list per test is right there. A bounce with the empty envelope sender (`<>`) is
  never answered by the `vacation` extension itself (RFC 5230 §4.6), so the script does
  not need `envelope`; a bounce whose envelope sender is not empty but whose `From` is a
  daemon is caught by the local parts and `multipart/report`. `vacation_tests.rs` checks
  each test alone with a small RFC 5228 evaluator (`one_header_alone_stops_the_reply`).
- **Older scripts.** The first format 2 scripts had the five tests of before
  (`not exists ["list-id", "list-unsubscribe"]`, …): the reader still recognises that
  form as WeMailIt's (`Guards::Legacy`, tried after the current form), never as made
  elsewhere, and the next save of the reply or the filters writes it in the current
  form (the script bytes differ, so it is always written).
- **Long lines.** A message line over 998 bytes (RFC 5322's limit for a line of the
  reply) is folded when the script is written: broken after its last space within the
  limit, else at a character boundary, each piece at most 998 bytes. The stored JSON
  keeps the line as typed, and folding is deterministic, so the reader still
  recognises the block.
- **Time zone.** Days are whole days in an IANA zone. The stored zone is the truth: the
  `GET` returns it (with `timeZoneKnown`, whether this machine's database knows it), and
  a `PUT` with `timeZone: null` keeps it (the engine reads the script before checking
  the days); a `PUT` names a zone only when the person changes the days or the zone.
  Days with `timeZone: null` and no stored zone are `timeZone` `unknown_zone`. A stored
  zone this machine does not know is still accepted with the same days (the stored
  offsets are kept) or switched off. Sieve `currentdate :zone` takes a fixed offset X,
  and its date turns over at midnight of X, so `day_offsets` (jiff) gives each edge the
  X for which the day's first instant in the zone is exactly midnight: X = that day
  00:00 read as UTC minus the day's first instant. On an ordinary day that is the
  offset in force; on a day whose midnight is skipped (America/Santiago on 2026-09-06:
  00:00 -0400 becomes 01:00 -0300) the day starts at its first instant (04:00 UTC,
  X = -0400), not an hour early. The first edge is the first day's start and the last
  edge is the start of the day after the last day, each exact; in between the reply
  runs whatever the offset (a change of offset does not move either edge).
- **No injection.** The subject and addresses are Sieve quoted strings (`"` and `\`
  escaped) and may hold no control character (C0, DEL or C1); the message is a `text:`
  string, dot-stuffed (a line starting with `.` gets a second one), with LF allowed and
  no other control character (no lone CR, NUL, tab, C1). The script never requires
  `variables` or `encoded-character`, so `${…}` stays plain text. Dates, offsets and the
  zone are checked to their exact shapes before they are written.
- **Recognition.** The reader accepts WeMailIt's section only if writing back what it
  parsed (the JSON comment line) gives the same lines (in the current or the older
  form); a hand-edited block makes the script "made elsewhere", shown read-only. The
  stored zone is checked for its shape only, never against this machine's database, so
  a reply saved by a WeMailIt with a newer database still reads as WeMailIt's. For a
  script made elsewhere (SOGo's, a hand written one) `read_foreign` reports what it can
  of a `vacation` command (subject up to 1,000 characters, days or seconds rounded up,
  at most 50 addresses of at most 254 characters, message up to 10,000 characters,
  dates), shown read-only, never written; over the script size limit it only says
  whether there is one.
- **Limits** (checked by the server and the desktop whatever the client checked, before
  any connection): subject at most 150 characters, message at most 4,000 (both Unicode
  scalar values, CRLF counted as one), days 1 to 30 (7 by default), at most 20
  addresses of at most 254 bytes, a known zone, only the account's own address (always
  included in `:addresses`), a body of at most 64 KiB, and the whole script within the
  filters' size limit (`vacation`, `script_too_large`). The days are checked only while
  the reply is on: both days or none (`YYYY-MM-DD`, years 1000 to 9999, a blank day is
  none), last not before first; off, days that cannot be used are dropped and days in
  the wrong order kept. Every problem is reported, in field order. `422
validation_failed` with paths such as `vacation.subject` and codes such as
  `too_long`, `control_character`, `bad_days`, `no_day`, `bad_date`,
  `last_before_first`, `unknown_zone`, `unknown_address`, `too_many_addresses`, `version`
  `invalid`; nothing typed is echoed. `api/vacation-validation-vectors.json` holds the
  server's exact answers (fields, codes and texts) to a set of requests; the server
  (`the_validation_vectors_are_the_servers_answers`) and the web fake
  (`web/src/api/fakeVacation.test.ts`) are both tested against it.
- **Routes.** As the filters: the mail access class, the person's own accounts only
  (another's is `404`), `403 forbidden` for a recovery or single sign-on session, CSRF
  on the `PUT`, and each request is counted before the account is looked at: a `GET`
  in its own window `Policies::mail_vacation_read` (60 a minute), so the reads of the
  bar, the status bar and the page cannot use up the saves, and a `PUT` in
  `Policies::mail_filters` (30 a minute, shared with the filters). Over either is `429
rate_limited` with `Retry-After`. Refusals by the mail server are `200` outcomes
  (`changed_elsewhere`, `read_only`, `missing_extensions`, `not_accepted`, `no_space`,
  `name_taken`, `unavailable`, `sign_in_refused`), never its text. The desktop
  commands have the same shapes and windows (`Policy::vacation_reads`, 60 a minute, and
  `Policy::filters`).
- **Audit.** A save that switched the reply on is `mail.vacation_on`, off
  `mail.vacation_off`, and a change to a reply that stays on `mail.vacation_changed`
  (with the names of the fields changed): the person, the account, `method`, the
  client's address, the days and the zone. Never the subject, the message or the
  addresses, and none of them is logged. The save and its audit event run in a task
  of their own (`tokio::spawn`, awaited by the handler), so a client that goes away or
  the request's time limit cannot leave a reply saved but not recorded. A save that
  timed out in the engine (the script may have reached the mail server after all) is
  `mail.vacation_unknown` (`outcome: "unknown"`, on or off, the days, the zone and
  `days` as asked). The filters save records its forwards the same way, and a timed
  out one records each forward that is on as `mail.filter_forward_unknown` (change
  `outcome_unknown`).
- **Web client.** One Save for the page; leaving with changes asks first
  (`leaveGuard.tsx`). `useVacationSummary` (`AppShell.tsx`) reads each account's reply
  for the bar above the list, the status bar and the Settings tag; it never writes on
  its own (an ended reply only offers Turn Off). Turn Off saves `enabled: false` with the
  kept text and offers Undo for 10 s, which saves it on again over the new version. The
  fake server (`web/src/api/fake.ts`) checks the fields exactly as the server (same
  order: the sizes, every field with a placeholder zone, the version, then the days in
  the stored zone; the vectors file above), and `nextVacationReads` makes its next
  reads fail (`throttled` `429 rate_limited`, `busy`, `failed`, `timeout`);
  `contract.test.ts` checks its traffic against `api/openapi.json`.
- **Tests.** `cargo test -p wemailit-core vacation` (writer golden output, each
  never-answered test alone, the older form, folding, injection attempts,
  dot-stuffing, the offsets with a real midnight gap, recognition, foreign scripts and
  their caps, the service against the fake ManageSieve server: the rules' order, the
  stored zone, a script too large), `cargo test -p wemailit-server --test vacation`
  (access, CSRF, validation and the vectors, the two rate windows, outcomes, audit
  without text, a client that goes away, a time-out recorded as unknown, the stored
  zone, a script too large) and `--test filters` (the same for the forwards), the
  desktop `commands::vacation` tests and `contract_tests.rs`, and in `web/`
  `src/settings/vacation.test.tsx`, `src/api/fakeVacation.test.ts` and
  `src/api/contract.test.ts`.
- **Needs a real Mailcow/Dovecot test.** None of this has run against Pigeonhole yet:
  that it accepts the script (`currentdate :zone` with an offset, `:addresses`,
  `relational` with `:value`), that the reply is sent once per sender per `:days`, that
  `X-Spam-Flag` or `X-Spam` is the header Mailcow's Rspamd adds, that lists and
  automatic senders are skipped, which extensions `SIEVE` advertises, and how SOGo's
  own vacation script looks to `read_foreign`.

### DAV (Calendar And Contacts) Base

The shared base of calendars (CalDAV) and contacts (CardDAV) is in the engine only
(`crates/wemailit-core/src/dav/`, `engine/dav.rs`, `store/dav.rs`). Contacts are
built on it (see [Contacts (Round One)](#contacts-round-one)), and so are calendars
(see [Calendar (Round One)](#calendar-round-one)). Items are kept as the
server sent them. **Round one only reads:** nothing is written to the
server (the client's `PUT` and `DELETE` with `If-Match` / `If-None-Match` exist,
crate-private and unused).

- **Where it asks.** Only the account's own IMAP host, only HTTPS on port 443
  (`dav::DAV_PORT`). The rule is `ConnectPolicy::check_dav`: the port must be exactly
  443, the host exactly the account's IMAP host, and that IMAP endpoint itself allowed;
  each resolved address is then vetted as for the IMAP endpoint (an administrator's
  rule for the mail server covers its DAV service and nothing else) and the engine
  connects to the checked address (`Dialer::connect_dav`, no second lookup). 443 is
  never added to the mail ports. There is no address field: nothing a client sends
  names a host, port or scheme. The certificate is verified as for mail (platform
  store, host name); no proxy settings are read. The rule compares the port with its
  own constant `DAV_PORT`, never with a port the caller passes. Tests move the port
  with `TestHooks::with_dav_port(port)` (feature `test-support`, refused in release
  builds) or `DavConnector::with_port` (`cfg(test)` / `test-support`); both give the
  DAV connector's own dialer the test port (`Dialer::with_dav_test_port`, same
  `cfg` gate), and nothing else ever moves it.
- **Sign-in.** HTTP Basic with the saved mail user name (`login_name`) and password,
  only over that TLS connection to that host; the header value is built in zeroized
  buffers and marked sensitive. A user name with `:` or a control character, or a
  password with NUL, CR or LF, is a refused sign-in without sending anything. A `401` /
  `403` is an outcome (`SignInRefused`) and never marks the account as needing its
  password (mail may work with it). Without a saved password nothing is asked
  (`authentication_failed`, as for mail).
- **Redirects.** At most `MAX_REDIRECTS` (3), only `301`/`302`/`303`/`307`/`308`, only
  to the same host and port over HTTPS without a user name, and only for reads (`GET`,
  `HEAD`, `OPTIONS`, `PROPFIND`, `REPORT`). Anything else is refused before any
  connection, so it never receives the password; discovery notes it as
  `RedirectRefused`. A redirect answering a change (`PUT`, `DELETE`) is never followed,
  not even on the same host: it fails with a typed protocol error.
- **Compression.** Requests ask for `Accept-Encoding: identity`; an answer whose
  `Content-Encoding` is present and not `identity` is refused before its body is read
  (a protocol error worded for DAV).
- **Discovery** (`OwnerHandle::discover_dav(account, kind)`, `dav/discover.rs`). For
  `/.well-known/caldav` (or `carddav`), then `/SOGo/dav/`: `PROPFIND` depth 0 for
  `current-user-principal`, the principal for `calendar-home-set` /
  `addressbook-home-set` (at most `MAX_HOMES`, 4), each home depth 1 for its calendars
  (`C:calendar`) or address books (`CR:addressbook`) with display name, colour
  (`calendar-color` as `#rrggbb`), ctag, sync-token, components and
  `current-user-privilege-set` (read-only unless `all`, `write` or `write-content`;
  not offered is not read-only). Every `href` is resolved against the address that
  answered and must stay on the host and port (principal, homes) and inside the home
  (collections), else it is skipped and counted. Outcomes (`DavDiscovery`, serialised
  with `outcome`): `found` (collections as stored, `skipped`), `none_found` (`tried`:
  each address with `not_found`, `redirect_refused`, `not_dav`, `no_principal`,
  `no_home`), `sign_in_refused`, `unavailable` (`unreachable`, `no_answer`,
  `not_https`, `tls`, `not_allowed`). A `401` / `403` at the well-known address still
  tries `/SOGo/dav/`; `sign_in_refused` is the outcome only when no address found
  anything and one refused the sign-in. Found replaces the stored collections of that
  kind (known ones keep their id, `shown`, items and sync state; new ones are shown);
  the other outcomes, and a discovery that fails part way (a home's listing that
  fails or is cut off ends the whole discovery with an error), keep what was stored.
  An address book or a calendar no longer listed (gone from the server, or now past
  `MAX_COLLECTIONS`, `MAX_HOMES` or outside its home) is kept for 30 days with its
  contacts or events (`GONE_KEEP_SECS`, the owner's decisions of 2026-12-05;
  migration 32 / PostgreSQL 11, `dav_collections.gone_at`, no further migration for
  calendars): see **Gone address books and calendars** below.
- **Gone address books and calendars** (`store/dav.rs`). While `gone_at` is set the
  collection and its items are hidden from every read, it is not offered as a place to
  save or move contacts or events (it is "not found"), never synced or written to
  (`collection_current` refuses it), and its items are not counted toward any storage
  cap. Nothing is deleted in Mailcow. For an address book that is: address books,
  contacts, search, completion, the sender check, recipients, lists, Find Duplicates,
  export, `dav_collections`, `dav_items`. For a calendar the condition is in
  `EVENT_CALENDAR` (`store/calendar.rs`), which every calendar reader uses: the
  calendar list and its totals, ranges (the views), one event, search, reminders,
  export (`export_calendar_of`; its pages also skip a calendar gone meanwhile), the
  writable calendar and event (new, changed, deleted, moved, split and imported
  events, Put Back from Recently Deleted, which answers `CalendarGone`, busy times),
  showing and hiding, and the meeting lookups (`own_event_calendars`,
  `calendar_events_with_key`); `calendar_event_by_key`, `calendar_events_of_item` and
  the import's `calendar_event_keys` check it too. A gone calendar's reminder states
  stay with its events. Copies under Recently Deleted Events are separate copies
  (their own 30 days) and stay listed, as when a calendar was removed before.
  Listed again, the mark is cleared at once and the collection is back with the same
  id and its items (event ids and reminder states kept); its sync token, ctag and its
  items' ETags are dropped, so its next sync lists and fetches every item again (one
  made again at the same path may reuse old ETags, as SOGo numbers them from the start;
  until then an item without an ETag cannot be edited or deleted, never blindly). One
  gone **more than** 30 days is deleted with its items (one gone exactly 30 days ago is
  kept; events take their reminder states with them, `ON DELETE CASCADE`), by
  `Store::forget_gone_collections(owner, kind, at)` at the start of every contacts or
  calendar sync of the owner (also when discovery then fails) and by every discovery
  of that kind, before any is brought back; never by a read. So a server cannot make
  the kept copies grow without end, an account keeps at most `MAX_GONE_COLLECTIONS`
  (200) gone address books and, apart from them, 200 gone calendars, each kind holding
  together at most the account's caps (`max_dav_items_per_account`,
  `max_dav_bytes_per_account`); past that the ones that went first are deleted sooner.
  Removing the account, or pointing it at another host, deletes gone ones with
  everything else. Calendars subscribed by address (`subscribed` 1 or 2) are never on
  the mail server: discovery never marks, keeps or forgets them, and their own rule
  (`forget_expired_removed_subscriptions`, 30 days after removal) never touches a
  gone calendar.
- **Sync** (`OwnerHandle::sync_dav_collection(collection)`, `dav/sync.rs`).
  `sync-collection` from the stored token when the collection offers it (a
  `sync-token`, or the report in `supported-report-set`); `403`/`409` with
  `DAV:valid-sync-token` starts again from an empty token (`token_refused`, a full
  listing). The report is handled one answer ("round") at a time: a truncated answer
  (`507` on the collection) is asked on from its token, at most `MAX_SYNC_ROUNDS` (50)
  rounds per sync. Each round's changes are fetched and stored, then its token is
  stored, so whatever ends a sync (the round limit, a cap, a left-out item, a broken
  connection) the next sync continues from the last token whose changes are all
  stored. A full listing (empty token) gets a new mark (`dav_collections.sync_gen`,
  `full_pending`); every member it lists is marked (`dav_items.seen_gen`), across
  rounds and syncs, and when its last round is stored the items it never listed are
  removed. Otherwise the ctag (`PROPFIND` depth 0; unchanged: nothing more) and a
  listing of every member's ETag (depth 1). Changed items are fetched with
  `calendar-multiget` / `addressbook-multiget` in batches of `MULTIGET_BATCH` (50),
  halved while an answer is over `MAX_MULTIGET_BYTES` (4 MiB); one item still over it
  (escaping can make an item's XML five times its size), and every item when the
  server has no multiget (`400`/`405`/`415`/`422`/`501`), by `GET`. Items are stored
  batch by batch byte for byte; item data is moved out of the parsed answer, not
  copied, and answers of listings and multigets are parsed on a blocking thread
  (`spawn_blocking`) so the operation's deadline still ends the operation. Removed
  members (`404` in the report, or missing from a full listing) are deleted. An item
  over `MAX_ITEM_BYTES` is left out (`too_large`) and not retried until it changes.
  `DavSync` is `Synced(report)`, `TooLargeToKeep { limit, report }` (see the storage
  caps), `SignInRefused` or `Unavailable`; `report.complete` says whether everything
  is stored and the token or ctag is the server's current one.
- **Other operations.** `dav_collections(account, kind)`,
  `set_dav_collection_shown(collection, shown)` (never sent to the server),
  `dav_items(collection, paging)` (at most 100 a page and no more once a page holds
  `MAX_PAGE_BYTES`, 16 MiB; ask on from `offset` plus the number returned). Every id is
  looked up within the owner and the scope's visible accounts: another owner's is "not
  found", like a missing one (`owner_tests.rs` covers all five operations).
- **Concurrency.** Discovery and sync run under the account's gate (`Access::Shared`):
  removing the account ends them with "not found". One per account at a time
  (`DavClaim`, else `Error::Busy`); each holds one of the owner's connection permits.
  Saving a new IMAP host (`update_servers`) ends the account's running discovery or
  sync (it fails as busy), waits for it to end (at most the call's time limit, else
  busy) and holds the claim until the change is saved, so none starts meanwhile.
- **XML** (`dav/xml.rs`, `quick-xml` 0.42 without default features: pure Rust,
  namespace-aware, already in the lockfile through Tauri). A document with a DTD is
  refused; only the five predefined entities and character references are resolved
  (any other entity is refused); UTF-8 only; at most `MAX_DEPTH` (32) levels,
  `MAX_ELEMENTS` (800 256: 16 per response) elements, `MAX_ATTRIBUTES` (32) per
  element and `MAX_RESPONSES` (50 016: a full listing of the largest collection
  kept, plus a few) responses. Compile-time checks keep these, `MAX_LISTING_BYTES` and
  `MAX_ITEMS_PER_COLLECTION` consistent. Elements are matched by namespace and local
  name, whatever the prefixes (`DAV:`, CalDAV, CardDAV,
  `http://calendarserver.org/ns/` for `getctag`, `http://apple.com/ns/ical/` for the
  colour). Text is kept raw (no line-end normalisation). Request bodies are built
  with fixed prefixes and escaped values.
- **Limits** (`dav/mod.rs`). Answers: head at most `MAX_HEAD_BYTES` (64 KiB) and
  `MAX_HEADERS` (100); discovery answers `MAX_SMALL_BYTES` (1 MiB), listings
  `MAX_LISTING_BYTES` (32 MiB: 50 000 members at about 640 bytes each), a multiget
  `MAX_MULTIGET_BYTES` (4 MiB), an item `MAX_ITEM_BYTES` (2 MiB); counted while
  streaming (`Content-Length` over the cap
  stops at once but is never trusted). Per operation `MAX_OPERATION_BYTES` (512 MiB)
  and `MAX_OPERATION_REQUESTS` (3 000). Times (`DavTimes`): connect and TLS 10 s
  each, head 30 s, a pause in a body 30 s, a request 120 s, a discovery 90 s, a sync
  600 s. Stored: `MAX_COLLECTIONS` (200) per account and kind; hrefs
  `MAX_HREF_BYTES` (4 096), ETags `MAX_ETAG_BYTES` (512), tokens `MAX_TOKEN_BYTES`
  (4 096), names `MAX_NAME_CHARS` (256).
- **Storage caps.** Per collection `MAX_ITEMS_PER_COLLECTION` (50 000) and
  `MAX_COLLECTION_BYTES` (256 MiB); per account `EngineLimits::max_dav_items_per_account`
  (200 000) and `max_dav_bytes_per_account` (1 GiB); per owner
  `max_dav_items_per_owner` (800 000) and `max_dav_bytes_per_owner` (4 GiB), all
  accounts together (none may be 0). They are checked in the transaction that stores
  a batch (`Store::store_dav_items`), against running totals: an item that would take
  the collection, account or owner over its cap is not stored. The sync then stops with
  `DavSync::TooLargeToKeep { limit: collection | account | owner, report }`: what was
  stored stays, the token does not move past what was not stored, and the next sync
  checks the caps before each batch (`Store::dav_cap_full`) and stops without
  fetching while the cap is still full, so it never loops over the same items.
- **Storage** (migration 8: `dav_collections`, `dav_items`). Collections store the
  mail host they were found on; every write checks, inside its own transaction, that
  the account belongs to the owner and still points at that host (and that the
  collection still belongs to it). Each collection keeps running totals of its items
  (`item_count`, `item_bytes`), kept by triggers on `dav_items` in the same
  transaction as every insert, change and delete; the account and owner use are sums
  over their collections, so no cap check counts items. `dav_items.raw` is the last
  column. Removing an account deletes its DAV rows
  (`Store::delete_account`); saving a new IMAP host deletes them in the same
  transaction (`Store::update_account_servers`), so nothing found on the old host is
  shown or synced, and a sync of the old host still running stores nothing. The
  password read for an operation is used only if the account still points at the host
  it started with. Nothing DAV is kept in memory, so `forget_owner` has nothing to drop.
- **Errors** (`Error::Dav`, `MailError::from_dav`): worded for "the mail server's
  calendar and contacts service (DAV)", never IMAP, never the server's text (the
  display and logs show the kind, method and status only). Logs carry the method,
  status, owner, account, kind and outcome; never a path, header or body.
- **Tests.** `cargo test -p wemailit-core dav` runs `dav/tests.rs` against the fake DAV
  server (`dav/fake.rs`, HTTP/1.1 over TLS on `127.0.0.1`, shaped like SOGo):
  discovery through the well-known redirect and the SOGo fallback, none found, `401` /
  `403`, redirects to another host, port or scheme refused with nothing connecting
  there, off-host and outside-home hrefs, DTD and entity XML, oversized and slow
  answers, plain HTTP, an untrusted certificate, a refused address, the sync-token
  flow, a refused token, the ctag and ETag fallback, multiget batches and the `GET`
  fallback, an item too large, the clean-up on removal and on a new host, and the port
  rule; and since the fix pass: the port refused without the test hook, a refused
  sign-in at the well-known address falling back to SOGo, compressed answers refused,
  changes never redirected, the multiget halving at the 4 MiB cap and the `GET` of a
  single oversized answer, a full listing of 50 000 members within the limits, the
  collection, account and owner caps (`too_large_to_keep`, and no fetch on the next
  sync), running totals across every kind of write, truncated answers keeping their
  progress across syncs (with the full listing's clean-up), and a new host ending a
  running sync. Not yet tried against a real SOGo (Mailcow) server: the
  well-known redirect, `current-user-principal` on `/SOGo/dav/`, `sync-collection`,
  `getctag`, `calendar-color`, the multigets and where shared calendars appear are
  assumptions from SOGo's documentation and other clients.

### Contacts (Round One)

"Read And Complete" (`design/mockups/contacts.html`, round one): address books,
completion, the sender check. Changes are round two (below).

- **Engine** (`crates/wemailit-core/src/contacts/`, `engine/contacts.rs`,
  `store/contacts.rs`, migration in `store/migrations.rs`).
  - `contacts/vcard.rs` reads vCard 2.1/3.0/4.0 (2.1 marked `oldVersion`): folded
    lines, escapes, labels (`TYPE`, Apple `X-ABLabel`), several emails, phones and
    addresses, birthday with or without a year, websites (`http`/`https` only, no
    user info; anything else is counted as a field not shown), `dial` (digits only, for
    `tel:`/`sms:`), the inline photo (decoded, sniffed as PNG/JPEG/GIF/WebP, never
    SVG; at most `MAX_PHOTO_BYTES` = 1 MiB and `MAX_PHOTO_PIXELS` = 16 M), fields
    not shown counted (`unknownCount`, also a second `FN`, `N`, `NICKNAME`, `ORG`,
    `TITLE`, `NOTE` or `BDAY` and lines that could not be read) and listed by
    property name only (`unknown`, each name once, at most 50, 300 characters each).
    The per-card caps (emails, phones, addresses, websites) are checked before a
    line's label or components are read; `X-ABLabel` labels are kept in a map of
    at most 300 (200 characters each).
    Hostile cards (no `BEGIN`, nesting, over `MAX_LINES` = 20 000, bad encoding) are
    `Unreadable`, never a panic; text is cleaned of control and hidden characters
    (`is_hidden_char`: controls, format characters, variation selectors, tag
    characters, Hangul fillers, blank braille and the like) and capped. The raw card
    is kept byte for byte in `dav_items.raw`.
  - **Folding** (`contacts::fold`, the same in `web/src/contacts/names.ts`): NFKC,
    lower case, NFD, every combining mark (`Mn`, `Me`), format character (`Cf`) and
    hidden character dropped, a few Latin letters without a decomposition mapped
    (æ→ae, ø→o, ß→ss, ł→l, đ→d, œ→oe, þ→th, ...), white space made single spaces.
    `nameKey` also drops the spaces. The shared cases are
    `crates/wemailit-core/src/contacts/fold_vectors.json` (`input`, `nameKey`,
    `letter`), read by the core tests and the web tests. Addresses are compared by
    `address_key`: trimmed, ASCII lower case only (never Unicode folding), so an
    address with a hidden or look-alike character never matches a saved one.
  - The index (`contact_index`, `contact_emails`, `recent_recipients`, migration 9)
    is written with each stored item: names, sort keys, the folded name words and a
    folded search text of whole words, each once (`MAX_NAME_TEXT_BYTES` 2 KiB,
    `MAX_SEARCH_TEXT_BYTES` 4 KiB), and up to `MAX_INDEXED_ADDRESSES` = 20 addresses
    with their address key, label (`label_kind`, `label_custom`), position and own
    search words. A query is split into words on spaces and on `@ . _ - +` too, and
    every word must start a word of the text, so "berg" finds "berg.example" without
    storing every suffix. The index's bytes count toward the DAV storage caps
    (`dav_items.size` is the raw bytes plus `IndexRow::stored_bytes`). Completion
    and the sender check read only the index, never a stored card: completion joins
    Recently Written To in SQL and ranks (recently written first, then sort order)
    before the cut, de-duplicating an address over books with `ROW_NUMBER`, books
    you can write to first. Lists (`KIND:group`, `X-ADDRESSBOOKSERVER-KIND:group`)
    and hidden books are left out (lists come in round three, as a group of their
    own). Every query joins `accounts` on the owner and the
    handle's visible accounts.
  - Owner operations: `address_books`, `sync_contacts(account, wait)`,
    `contacts_sync`, `contacts(ContactQuery)`, `contact`, `complete_addresses`,
    `check_senders`, `forget_recent`, `sync_contacts_in_background`. A contacts
    sync runs in a task of its own (state in memory, `Idle` / `Running` /
    `Finished`, with `running`, `background` and `lastSyncedAt`, the latest
    `last_synced_at` of the account's books on its current host); a second request
    joins the running one. Removing an account forgets its run.
  - **Recently Written To** is recorded in a task of its own after the SMTP server
    accepted recipients (only the accepted ones; nothing for a failed send), per
    account and tied to the account's mail host (`recent_recipients.host`; deleted
    with the account's DAV data when the host changes), at most `MAX_RECENT` = 500
    per account, the oldest dropped.
  - **The saved sender** (`savedSender`) prefers a contact in a book you can write
    to; `readOnly` says the one shown is in a read-only book.
  - **Background.** Background sync (server and desktop) runs an account's contacts
    sync after the account's mail sync succeeded, in the same slot and one account
    after another (`SyncSlots::begin_background_after`: a press never joins it, and
    it gives way to every press like the mail sync), when due:
    `CONTACTS_BACKGROUND_INTERVAL` (15 minutes) after the last run,
    `CONTACTS_BACKGROUND_RETRY` (1 hour) after one that found nothing or failed. It
    never removes a password or changes the account's outcome. A contacts Sync
    pressed while it runs joins it, and the run then carries on in a task of its
    own if the background sync gives way; otherwise a run that gave way is put back
    as it was. `ContactsBackground` is `Ran(outcome)`, `NotDue` or `Busy` (another
    run of the account holds its turn).
  - Limits: `MAX_CONTACTS_PAGE` 500, `MAX_QUERY_CHARS` 200, `MAX_QUERY_WORDS` 10,
    `MAX_COMPLETIONS` 10, `MAX_SENDERS` 200, `MAX_SENDER_CHARS` 320,
    `MAX_CLASH_ADDRESSES` 5.
- **Server routes** (`crates/wemailit-server/src/api/contacts.rs`), all
  `Access::Mail` through `MailAccess` (a Mailbox Login session sees only its account;
  single sign-on and recovery sessions get `403 forbidden`; another person's id is the
  same `404 not_found` as a missing one; each request is counted, then the id is
  checked, before the body is read):

  | Route                                    | Body / result                                                  | Rate window   |
  | ---------------------------------------- | -------------------------------------------------------------- | ------------- |
  | `GET /mail/address-books`                | `AddressBooksView` (passive when asked)                        | contacts      |
  | `POST /mail/accounts/{id}/contacts/sync` | waits up to 2 s, then `ContactsSyncView`                       | contacts sync |
  | `GET /mail/accounts/{id}/contacts/sync`  | `ContactsSyncView` (passive when asked)                        | contacts      |
  | `POST /mail/contacts/query`              | `ContactQueryRequest` → `ContactPageView` (default 200)        | contacts      |
  | `GET /mail/contacts/{id}`                | `ContactView`, the photo as a `data:` URL (passive when asked) | contacts      |
  | `POST /mail/contacts/complete`           | `CompleteRequest` → `CompletionView` (default 8)               | completion    |
  | `POST /mail/contacts/senders`            | `SendersRequest` → `SendersView` (passive when asked)          | contacts      |
  | `POST /mail/contacts/recent/forget`      | `{address}` or `{all: true}` → `ForgottenView`                 | contacts      |

  Rate windows per person (`throttle.rs`): contacts 300 a minute
  (`mail_contacts`), completion 300 a minute (`mail_contacts_complete`), contacts
  sync 20 in 5 minutes (`mail_contacts_sync`). Bodies are `deny_unknown_fields`;
  validation gives `422` with `too_long`, `invalid`, `too_many` or `required`.
  `POST /mail/contacts/senders` changes nothing, so it is the one POST that may carry
  `X-Passive-Request: 1` (`Idle::LookupWhenAsked`, `Routes::mail_lookup`); CSRF is
  still checked. There is no photo route: the photo is embedded in `ContactView`
  (CSP `img-src data:` already allows it).

- **Desktop commands** (`commands/contacts.rs`): `mail_address_books`,
  `mail_contacts_sync`, `mail_contacts_sync_status`, `mail_contacts_query`,
  `mail_contact`, `mail_contacts_complete`, `mail_contacts_senders`,
  `mail_contacts_forget_recent`, with the server's shapes and checks and the same rate
  windows (`limits.rs`); main window only (`capabilities/default.json`).
- **Web** (`web/src/contacts/`): `ContactsView.tsx` / `ContactCard.tsx` /
  `ContactsWindow.tsx` (the window), `contactsModel.ts` (labels, safe links, map
  address, sync wording), `names.ts` (`fold`, `nameKey`, `mixesAlphabets`,
  `looksLikeAddress`, `senderLabel`), `contactsClient.ts` (`ContactsClientContext`,
  provided in `App` like the filters client; `ContactsNavContext`, provided in
  `AppShell`). In mail: `compose/RecipientField.tsx` (the combobox),
  `mail/senderFacts.ts` (the sender check, cached 5 minutes, forgotten after a
  contacts sync), `mail/SenderCard.tsx`. `http.ts` keeps a photo only when it is a
  `data:image/(png|jpeg|gif|webp);base64,` URL and websites only when `http`/`https`.
- **Fakes and tests.** `wemailit_core::testing::FakeContacts` (feature
  `test-support`) is the DAV fake with a test certificate for other crates' tests
  (`start`, `add_book`, `put_card`, `set_read_only`, `hide_service`,
  `set_password`). Engine: `cargo test -p wemailit-core contacts` and the contacts
  sync tests in `dav/tests.rs`; `owner_tests.rs` covers every new operation. Server:
  `tests/contacts.rs` (sync, listing, search, card, sync states, isolation,
  completion and Recently Written To, refused recipients and failed sends not
  recorded, the sender check, background sync of contacts after mail, validation and
  CSRF, rate limits) and the id sweeps in `tests/mail.rs` and `tests/mail_security.rs`. Web:
  `web/src/api/fakeContacts.ts` (`FakeServer.contacts`: `nextOutcomes`,
  `runningPolls`, `forbidden`, `empty`, `throttleNext`) and the tests next to each
  file.
- **Not tried against a real SOGo server** (see the DAV base above).

### Contacts (Round Two)

"Add And Edit" (`design/mockups/contacts.html`, round two): new, changed, copied,
deleted and restored contacts, Recently Deleted and export. Lists are round three
(below).

- **Engine.** `contacts/edit.rs` (tests in `contacts/edit_tests.rs`) and
  `engine/contacts_write.rs`.
  - `ContactFields` is what the editor changes; `edit::check(base, fields, year)`
    returns `FieldProblem { field, code, message }` with the mockup's words (`field`
    like `emails.2.value`; codes `required`, `email`, `phone`, `day_month`,
    `days_in_month`, `year`, `leap_day`, `website`, `too_long`, `too_many`,
    `control_characters`, `custom_label`, `card_too_large`, `not_editable`,
    `company_units`). A contact needs a name, a company or an email address.
    `check` takes the **stored** card's `EditorFields` (`edit::editor_fields(raw)`:
    the fields, the `locked` ones and whether `ORG` has units), never the client's
    `base`: values equal to stored ones are not refused again, a changed locked field
    is `not_editable`, clearing a company whose `ORG` has units is `company_units`.
    Control characters (CR, LF, U+2028/U+2029 and the rest) are refused in every
    field, so no field text can add a line; a note's line ends are escaped (`\n`).
  - **Notes and long text.** A note is edited as stored (unescaped, CRLF to LF,
    trimmed), never from shown or capped text. A note over `MAX_NOTE_CHARS` (10,000)
    or with refused characters, and a name part, company, title or nickname over
    1,000 characters, is **locked** (`lockedFields` in the card view): shown, never
    rewritten. Typing over the limit is `too_long` (422).
  - **The base.** `PUT` sends `{revision, base, fields}`; `base` is the card view's
    `fields` unchanged. It is capped like the fields (`edit::check_base`: problems
    `base.<path>` `too_many`/`too_long`, 422) and must equal the stored card's
    fields (normalized), else the answer is `Changed` with `merged`
    (`edit::merge(base, fields, stored)`: entries matched by value and label; the
    newer version wins where only it changed; a removal of an entry the server
    changed removes nothing). Apply sends `{revision: contact.revision, base:
contact.fields, fields: merged}`.
  - **Line by line** (`edit::apply(raw, base, fields, now)`): the card is split into
    logical lines with their byte spans; only the lines of fields that differ between
    `base` and `fields` are replaced, removed or added (after the last line of their
    kind, before `END:VCARD`), with `REV` updated. Every other byte (unknown and `X-`
    properties, parameters, groups, photos, line ends, folding) stays as it was.
    Each line is read once (`Doc` entries computed once per property); within one
    save a line is matched at most once, so a Remove of one of two equal numbers
    removes one line, and duplicates differing only in `TYPE` lose the right one.
    A label-only change rewrites the parameters and keeps the value bytes; a
    quoted `TYPE` stays quoted; a custom label (`X-ABLabel`) moved to another row
    goes with it (a new `itemN` group when needed); orphaned `X-ABLabel` lines go in
    one walk. `FN` is regenerated only when it was empty or equalled the generated
    form; an unreadable `BDAY` is replaced, not doubled; an `ORG` with units is never
    removed. Work is bounded: at most 2,000 lines (`MAX_EDIT_LINES`), 200 lines of one
    property (`MAX_EDIT_PROPERTY_LINES`), a work budget (`MAX_EDIT_WORK`, counted by
    `apply_counted`, tested) and a 2 s deadline; past any of them the card is
    `too_large` (not edited). Written lines are folded at 75 octets on character
    boundaries. Cards WeMailIt does not change (`NotEditable`: `read_only_book`,
    `unreadable`, `old_version` (2.1), `undecodable`, `no_version` (no `ETag`),
    `too_large`, `not_kept`) are refused (`Refused`) and the card view says why
    (`editable`, `notEditable`).
  - **New cards** (`edit::new_card`): vCard 3.0 with `UID` (a random UUID, also the
    file name `<uid>.vcf`), `FN`, `N`, `PRODID` and `REV`; at most
    `MAX_CARD_BYTES` (the DAV item cap, 2 MiB). Copy To My Contacts writes the card
    with a new `UID` (`edit::with_new_uid`).
  - **Writes** run under the account's DAV claim (a running sync: wait up to 3 s, then
    `Busy`), with `If-None-Match: *` for a new card or a restore and `If-Match:
<stored ETag>` for a change or a delete. A `412` writes nothing: the card is
    fetched again and stored, and the answer is `Changed` (with the newer contact and
    `merged`). After every write the card is fetched again (`fetch_one` keeps only the
    answer whose href is the one asked) and stored, so what is stored is what the
    server keeps. A change whose `revision` is not the stored `ETag` is `Changed`
    without asking the server. When the written card cannot be stored here (storage
    caps) the answer is still `saved` with `kept: false` and a contact built from the
    card as written: not editable (`not_kept`), no revision or fields, id `""` for a
    new or copied contact; the next sync shows it.
  - Owner operations: `check_address_book`, `check_contact` (the id checks the routes
    make before reading a body), `create_contact`, `update_contact`, `copy_contact`,
    `delete_contacts` (1 to `MAX_DELETE` = 100; every id and the read-only check first,
    so one foreign or read-only contact means nothing is deleted), `deleted_contacts`,
    `restore_contacts`, `export_contacts` (`MAX_EXPORT` = 500 ids or one book, at most
    `MAX_EXPORT_BYTES` = 8 MiB, built as one string with no other copy; a stored card
    that is not UTF-8 is skipped and counted in `skipped`; the file name is
    `contacts::export_file_stem` (the app's `safe_filename` rule, without `.vcf`,
    "contacts" when nothing is left), from the store only). Every id is looked up within the
    owner and the handle's visible accounts; foreign and missing are the same
    `NotFound`; whether a book is writable is the stored collection's
    (`read_only` from the server's privileges), never the caller's word.
  - **Recently Deleted** (`contact_deleted`, migration 12). **No copy, no delete:**
    the copy (account, host, book, path, name, first address, raw card) is stored
    first (`keep_deleted_copy`), then the `DELETE` is sent. A copy that cannot be
    kept (the card no longer stored, or the request's own copies would pass 1000 per
    account or 64 MiB per account; a request never drops its own copies for room)
    answers `copy_not_kept` and that contact is not deleted. On `412` the copy is
    removed (`changed`); on `404` it is kept (`gone`, with `deletedId`); when the
    server does not answer it is kept (`unavailable`, with `deletedId`: the delete
    may have happened) and the rest of the request is `not_tried`. Copies older than
    30 days (`DELETED_KEEP_SECS`), past 1000 per account or 64 MiB per account (the
    oldest first) are dropped when a copy is kept, and every contacts sync first
    purges expired copies of every account (`purge_expired_deleted`); removing an
    account or changing its mail host drops them. Restore writes the copy back at
    its path with `If-None-Match: *` (`exists` when something is there, the copy
    stays and `contactId` is null; `book_gone` when the book is gone or read-only now).
- **Server routes** (`api/contacts_write.rs`): counted first (`mail_contacts_write`,
  60 a minute; Recently Deleted counts as a read), then the path id is checked, then
  the body is read (create and update at most 256 KiB, through `Request` so a foreign
  id never has its body read). Errors: `422 mail_action_refused` (read-only book or a
  card not changed), `422 validation_failed` (field problems, including `base.*`),
  `429 mail_busy` (a sync of the account runs), `413` (export over 8 MiB). Audit
  (server only):
  `mail.contact_created` (`count`, `copied`, `restored`), `mail.contact_changed`,
  `mail.contact_deleted` (`count`, per account), with account, sign-in method and
  book only.

  | Route                                        | Body / result                                  |
  | -------------------------------------------- | ---------------------------------------------- |
  | `POST /mail/address-books/{bookId}/contacts` | `{fields}` → `ContactSaveView`                 |
  | `PUT /mail/contacts/{contactId}`             | `{revision, base, fields}` → `ContactSaveView` |
  | `POST /mail/contacts/{contactId}/copy`       | `{bookId}` → `ContactSaveView`                 |
  | `POST /mail/contacts/delete`                 | `{ids}` → `DeleteResultsView`                  |
  | `GET /mail/contacts/deleted`                 | `DeletedContactsView`                          |
  | `POST /mail/contacts/deleted/restore`        | `{ids}` → `RestoreResultsView`                 |
  | `POST /mail/contacts/export`                 | `{ids}` or `{bookId}` → `ContactsExportView`   |

- **Desktop commands** (`commands/contacts_write.rs`): `mail_contact_create`
  (`{bookId, request}`), `mail_contact_update` and `mail_contact_copy`
  (`{contactId, request}`), `mail_contacts_delete`, `mail_contacts_restore` and
  `mail_contacts_export` (`{request}`), `mail_contacts_deleted` (`{}`), in the same
  order of checks (window `contacts_write`, then the engine, then the ids, then the
  request). Export opens the native Save dialog and writes the file from Rust
  (`{saved, count, skipped}`).
- **The account's own address book** (`personal` on `AddressBookView`, server and
  desktop). The engine decides it from where the book is on the server, never from
  its name: `contacts::is_personal_href(href, home)` is true for a book directly in
  its address-book home (the `addressbook-home-set` it was found in) under the path
  segment `personal`, which is the book SOGo makes for every user
  (`/SOGo/dav/<user>/Contacts/personal/`). The comparison is exact and on cleaned
  path keys, so books shared by others (`<owner>_<name>`) never match. No
  migration: `dav_collections` already keeps `href` and `home`, and
  `Store::address_books` marks the first such book of the account (lowest id) only,
  so there is at most one per account and none when it cannot be told (another
  server, another layout). The web client (`contactsModel.defaultBook`) starts New
  Contact, Add To Contacts and Copy To My Contacts with the account's `personal`
  book when it is writable, else its first writable book; `http.ts` reads a missing
  `personal` as false and keeps it on the first marked book only.
- **Unsaved changes when the desktop window closes.** A webview window closed by the
  system does not run `beforeunload`, so the page tells the app
  (`commands/window.rs`): `window_close_guard {guarded, onCloseRequested}` is sent
  whenever a contact draft starts or ends (`AppShell`, through
  `api/tauri.ts` `createWindowCloseGuard`; calls are sent in order and only the
  latest handler is called). `onCloseRequested` is a Tauri `Channel`. While guarded,
  `lib.rs` `on_window_event` holds the main window's `CloseRequested`
  (`prevent_close`) and sends one message on the channel; the page shows **Discard
  Your Changes?**, and **Discard Changes** calls `window_close`, which drops the
  guard and closes the window the usual way (the exit hold then applies as for any
  close). Without a draft, or when the page cannot be told (its channel is gone), the
  window closes as before; the guard is dropped when the window is destroyed. The
  capability gained only `allow-window-close-guard` and `allow-window-close` (the two
  app commands): a channel's small messages are delivered by the app into the page
  that made the channel, not through Tauri's event system, so no `core:event:*` or
  `core:window:*` permission is granted. The browser keeps its own `beforeunload`
  question. The two commands have no server operation; their test is
  `commands::window` (held and told, closed after Discard, a page that cannot be told
  never keeps the window open) and `web/src/shell/desktopClose.test.tsx`.
- **Web**: `contacts/ContactEditor.tsx` (the form), `contactEdit.ts` (fields, checks,
  the conflict rows), `ContactDialogs.tsx` (discard, delete, changed on the server,
  Add To Contacts), `MoreMenu.tsx`; the fake (`fakeContacts.ts`) keeps etags, read-only
  books and Recently Deleted like the engine.
- **Tests.** Engine: `contacts/edit_tests.rs`, the fake-DAV tests in
  `dav/contacts_write_tests.rs` (create, line by line, conflict, gone, read-only and old
  cards refused, injection and folding, limits, delete and restore, copy and export,
  a forged base, the conflict merge saved, a contact saved but not kept, no copy no
  delete, an already-gone delete, the purge by sync, non-UTF-8 export),
  and `owner_tests.rs`. `edit_tests.rs` covers duplicates (two equal numbers, change
  one and remove the other, reorder, `TYPE`-only duplicates), the merge, locked
  notes, `BDAY`, `ORG` units, a custom `FN`, label-only bytes, moved custom labels,
  quoted `TYPE`, U+2028, base caps and counted line work. Server:
  `tests/contacts_write.rs` (flow and audit, a second person's ids before any body,
  CSRF, the rate window). Desktop: the contract tests. `FakeContacts` gains `items`
  and `writes`.

### Changing Contact Lists (B1–B7)

Decisions B1–B7 of `design/mockups/contact-lists-and-merge.html` (merging, B8–B17, is
[Merging Contacts](#merging-contacts-b8b17)). Server and desktop offer the same
operations.

- **The format of a new list is decided in one place**:
  `contacts::lists::new_list_format(book_href)` (`crates/wemailit-core/src/contacts/lists.rs`).
  A book under `/SOGo/dav/` gets SOGo's own list (`BEGIN:VLIST`, `CARD;EMAIL=…;FN=…:<file>`
  lines, file `<uid>.vlf`, content type `text/x-vlist; charset=utf-8`); every other book
  gets a vCard 4 group (`KIND:group`, `MEMBER:urn:uuid:<uid>` or `MEMBER:mailto:<address>`,
  `<uid>.vcf`). An existing list keeps its format: vCard 4 groups, Apple's
  `X-ADDRESSBOOKSERVER-KIND`/`-MEMBER` form and SOGo lists are all changed in place.
- **A change is a diff** (`update_list`): an optional new name (needs the `revision` read,
  so a rename never lands on a version not seen), members to add (`{contactId}` of the
  list's own book, a person, or `{address, name?}`) and member **keys** to remove. Every
  member of `ListMemberView` carries its key: `c:<uid>`, `a:<address>`, `f:<file>` (SOGo
  card reference) or `r:<address>` (a SOGo plain address), lower-cased; a member that
  cannot be named (a SOGo file name with a space) has no key and cannot be removed here.
  Adding one already in the list is skipped. The writer (`lists::apply_change`) changes
  only the member and name lines it must; every other line stays byte for byte. Validation
  answers `422 validation_failed` with fields `name`, `add.N` (`other_book`, `list`,
  `not_member`), `add.N.address`, `add`, `remove`, `revision`; a read-only book or a list
  WeMailIt cannot change is `422 mail_action_refused`.
- **Limits (B5)**: at most 500 added per request (`MAX_ADD_MEMBERS`), 1,000 members per
  list (`MAX_LIST_MEMBERS`), 1,000 removed per request (`MAX_REMOVE_MEMBERS`), names of at
  most 255 characters, 5,000 lines per list card (`MAX_LIST_LINES`); a list past 1,000
  members can only be renamed. Request bodies at most 1 MiB (copy 4 KiB).
- **Writes** use the contact writes' rules: the DAV claim, `If-None-Match: *` for a new
  list or a copy, `If-Match: <stored ETag>` for a change; a stale `revision` or a `412` is
  `changed` with the newer list; the list is fetched again and stored after the write.
- **Undo (B7)**: a saved change keeps the list as it was in `contact_list_undo`
  (SQLite migration 23, PostgreSQL step 2) for `LIST_UNDO_SECS` = 120 s, at most 50 per
  account, for its owner only; `undo_list_change` writes it back with `If-Match` of the
  version the change made, so it never writes over a later change (`changed`), and works
  once. That version is the `ETag` the server answered the change's `PUT` with: no
  `ETag`, or a list fetched again that is already another version (a change landed in
  between), and no undo id is given. Rows past their time go whenever one is kept or
  used, and a deleted list's rows go with it. The web shows Undo for 10 s
  (`listEdit.LIST_UNDO_MS`, waiting while hovered or focused); the server keeps it longer
  so a slow click still works. New lists and copies have no undo id. A future import of
  an old `mail.db` into PostgreSQL must carry `contact_deleted.is_list`;
  `contact_list_undo` rows may be dropped (they last two minutes).
- **A SOGo server that refuses SOGo's list format** (`403`, `415` or `422` on the `PUT` of
  the new `.vlf`, `DavSession::put_format`) gets the same list as a vCard 4 group
  (`.vcf`) in the same book, in the same DAV session (`put_new_card`).
- **No duplicate lines**: a member whose address is named by a line already (a
  `mailto:` member, a SOGo `CARD;EMAIL=`) is skipped, and `contact_lists` finds a
  person's SOGo plain-address member (with or without a saved name) by an address only
  they have in the book. A member's `UID` is written exactly as its card has it
  (escaped), and a SOGo file name with `/` or `%` once decoded names no member, so every
  member written reads back with the key that removes it.
- **Delete (B6)** goes through `delete_contacts`: lists are allowed now and their copy
  under Recently Deleted is marked `is_list` (migration 23); Restore writes it back with
  the same bytes, so the same members.
- **Copy List To My Contacts (B4)**: `copy_list(list, book)` writes a new vCard 4 or SOGo
  list (by the target book's format) whose members are the source members' addresses;
  the web says how many were left out (no address, not found, nested, past 1,000).
  Delete List is offered for any list of a writable book whose version is known, also
  one WeMailIt does not change line by line.
- **The lists of a person** (`contact_lists`): every list of the person's book, with the
  person's member key or null; for the card's Lists section and Add To List's ticks.
- **Routes** (`api/contacts_lists.rs`, counted in `mail_contacts_write` first, then the
  path id, then the body; a foreign id is the same `404` before any body is read). Audit:
  `mail.list_created` (`count`, `members`, or `copied`), `mail.list_changed` (the counts
  of the change, or `undone`), and deleting lists is `mail.list_deleted` (`count`; a
  request with people and lists records `mail.contact_deleted` for the people too);
  account, sign-in method and book only, never a name or an address.

  | Route                                     | Body / result                                        |
  | ----------------------------------------- | ---------------------------------------------------- |
  | `POST /mail/address-books/{bookId}/lists` | `{name, members}` → `ListSaveView`                   |
  | `PUT /mail/lists/{listId}`                | `{revision?, name?, add?, remove?}` → `ListSaveView` |
  | `POST /mail/list-changes/{changeId}/undo` | → `ListSaveView`                                     |
  | `POST /mail/lists/{listId}/copy`          | `{bookId}` → `ListSaveView`                          |
  | `GET /mail/contacts/{contactId}/lists`    | `ContactListsView`                                   |

  `ListSaveView` is `{outcome: saved | changed | gone, contact, kept, undoId}`.

- **Desktop commands** (`commands/contacts_lists.rs`): `mail_list_create`,
  `mail_list_update`, `mail_list_copy`, `mail_list_undo`, `mail_contact_lists`, with
  numeric ids, in the server's order of checks; arguments at most 1 MiB.
- **Web**: `contacts/ListEditor.tsx` (New List and Edit List, Add A Member as a combobox,
  the conflict and error notes), `listEdit.ts` (limits, typed addresses, texts),
  `AddToListDialog.tsx` (a sheet on a phone), `ListCard.tsx` (Edit List, the read-only
  reason, Copy List To My Contacts, Delete List…), the Lists section in `ContactCard.tsx`,
  and `ContactsView.tsx` (New List, Add To List on the card menu and the choose bar,
  Delete on lists, the 10 s Undo note, the list mark in Recently Deleted). Add As A New
  Contact saves the contact first (the existing create route), then adds it as a member.
- **Tests.** Engine: `contacts/lists_tests.rs`, the fake-DAV tests in
  `dav/contacts_lists_write_tests.rs` (VLIST and vCard writes and headers, validation,
  limits, Apple lines kept, undo byte for byte and once, conflicts, read-only refused,
  delete and restore, copy, the lists of a person), the store test
  `list_undo_is_kept_briefly_for_its_owner_only` on both back ends. Server:
  `tests/contacts_lists_write.rs` (the flow and audit, a second person's ids, CSRF and the
  rate window). Desktop: the contract tests. Web: `ContactsListEdit.test.tsx`, and the
  contract tests check the fake against `api/openapi.json`.
- **Not tried against a real SOGo server.** Contact writing (create, line-by-line
  change, conflict, delete, restore, copy) has only been tested against the
  SOGo-shaped fake DAV server (`dav/fake.rs`), not a real SOGo (Mailcow) server:
  how SOGo answers `If-Match`/`If-None-Match`, keeps unknown lines, groups and
  `X-ABLabel`, and names new cards is assumed from its documentation and other
  clients.

### Merging Contacts (B8–B17)

Decisions B8–B17 of `design/mockups/contact-lists-and-merge.html`. Server and desktop
offer the same six operations (`crates/wemailit-core/src/engine/contacts_merge.rs`); the
pure parts (keys, groups, the merged card) are `contacts/merge.rs`.

- **Finding (B8, B9)** reads only the stored index of one account, never a server and
  never whole cards (review M6): `contact_duplicates(owner, account, hidden, of)`.
  `contact_index` gains `dup_name` (the full name), `dup_phones` (at most 20 numbers,
  one per line) and `dup_changed` (`REV`), written with every index row (SQLite
  migration 26 sets `contacts_reindex`; a PostgreSQL row still NULL is read from its
  card one at a time until the next reindex). Keys: `address_key` of every email,
  `name_key` of the full name, and phone buckets by `phone_key` (the last nine digits,
  a pre-filter only). Two numbers in a bucket are compared with `phone_match`
  (review M2): `Same` (all digits equal), `Equal` (the same number with and without a
  1 to 3 digit country code or a trunk 0, the rest identical; a number is international
  when written with `+` or `00`), `Alike` (only the last digits match) or `Different`.
  Same and Equal are `phone` (Likely); Alike is `PhoneAlike`, answered as `phone` with
  `likely: false` ("Similar phone number"), and merging keeps both numbers. Union-find
  over the shared keys; a group is Likely when any of its pairs is `email` or an equal
  `phone`, else Possible. A key shared by more than `MAX_SHARED_VALUE` = 50 people
  groups nobody; lists never take part. At most `MAX_DUPLICATE_CONTACTS` = 5,000 people
  are compared (`notCompared` says how many were not), `MAX_GROUPS` = 500 groups, 20
  contacts shown per group (`more`). With `of` (the card's hint, `?contactId=`), only
  the people sharing an address, a name or a number with that contact are loaded
  (`duplicate_people_near`), so the groups hold its direct matches only. The
  whole-account GET has its own limit, `mail_contacts_duplicates` (20 per 5 minutes,
  desktop the same); the `contactId` GET counts as a contacts read.
- **Not The Same Person (B11)**: `contact_not_same (account_id, host, key_a, key_b,
made_at)`, a pair of the two cards' stable keys (so it survives a sync), at most
  `MAX_HIDDEN_PAIRS` = 5,000 per account (the oldest go). Pairs of an account whose
  server host changed are dropped. A hidden pair is left out of the shown groups; the
  hidden groups are made of hidden pairs whose two contacts are not in one shown group.
  `hide_duplicates(ids, hide)` takes 2 to 20 contacts and answers how many pairs
  changed. Nothing is ever written to a card.
- **Preview (B12)**: `merge_preview(ids)`, 2 to 5 people (`MIN_MERGE`, `MAX_MERGE`), each
  with the lists of its own book that name it; `blocked` is `accounts` (more than one
  mail account) or `read_only` (a book shared read only), and `keepId` is a writable
  one, then the one in the account's own book, then the one changed last (`REV`). A
  list among the ids is `422 mail_action_refused`.
- **The merged card (B13, B14)**: the kept card is changed line by line
  (`edit::apply`): emails, phones, postal addresses and websites of all (each once,
  by `address_key`, `phone_match` Same or Equal, and the case-folded address), and name, nickname,
  company with title, birthday, note (or both notes, joined by a blank line) and photo
  from the contact chosen for each (`MergeChoices`; `null` keeps the kept card's own).
  Lines WeMailIt does not show stay byte for byte; the others' unknown lines the kept
  card lacks (by property name and text, groups renamed so they do not clash) are added
  as written (`unknownAdded`). The photo is a choice whenever more than one contact has
  one (review M3); a chosen photo of another vCard version is rewritten
  (`photo_for`: `data:` URI for 4.0, `ENCODING=b;TYPE=` or `VALUE=uri` for 3.0, M7).
- **Writing order (B15, B16)**, each write checked: (1) copies of every contact and of
  every list that will change go to `contact_deleted` in one transaction, all or none
  ("no copy, no merge"); (2) the kept card `PUT` with `If-Match` of the revision shown;
  (3) every list of a merged-away card's book that names it (by card, not by a plain
  address, which the joined addresses still match) is changed to name the kept one
  (`lists::apply_change`, `If-Match`) with the same email address the list used for
  that member (review M5; the kept card has it, since addresses are joined, and a SOGo
  line whose address is not on the card keeps the list's own address text); a list in
  another book than the kept card's gets that address as a plain member, and a member
  with no address to point to stays as it was (M4). A list WeMailIt cannot change is
  `skipped` with a `reason` and never shown as done; (4) each merged-away card `DELETE`
  with `If-Match`. A stale
  `revision` or a `412` before anything was written is `changed` with the newer cards;
  later, a step that fails stops the run and the steps after it are `not_tried`
  (`finished: false`). `finish_merge(mergeId)` tries the steps not done again, in order.
  `copyOnly` (Copy Details Into) writes only step 2: the others may be read-only or in
  another account, and are never changed.
- **The journal** is the copies themselves: `contact_deleted` gains `merge_of` (the
  kept contact's copy id), `merge_role` (1 merged away, 2 the kept contact as it was, 3
  a list as it was; 0 an ordinary copy), `copy_etag` (the version copied),
  `merge_etag` (the version the merge wrote), `merge_body` (what it wrote),
  `merge_done`, `merge_tried` (a write was sent but its answer was lost, review H1),
  `merge_busy`/`merge_busy_at` (one operation per merge at a time, claimed in the store
  on both back ends; another one gets "already in progress", M1; renewed before every
  write, and a renewal that fails stops the operation with `busy`), `merge_undo` (once
  set, Try Again is refused, also when it is set after Try Again claimed the merge) and
  `merge_skipped` on the kept copy (the lists skipped on the first run, one
  `reason<TAB>name` per line, so Try Again still answers them). A SOGo list that already
  names the kept card keeps the merged-away card's address as a plain line rather than
  losing it (recheck L-d).
  Before Try Again or Undo acts on a tried step, the server's card is read: a PUT
  already applied (the card equals `merge_body`) is taken as done, a DELETE already
  applied as done, and Undo removes a copy only after it verified the same contact is
  on the server with the same content; otherwise the copy stays. SQLite migration 26 (after the calendar moves' 25), PostgreSQL
  step 5 (after their step 4; flags `SMALLINT` 0/1, bodies `BYTEA`). The copies expire with
  Recently Deleted (30 days); a copy of a step not yet done is not listed there, and
  the kept contact's copy is listed with Undo Merge only (Restore would find the
  contact there), with `mergeUnfinished` and Try Again while any step is not done
  (review L1).
- **Undo (B17)**: `undo_merge(mergeId)`, in order: the merged-away contacts are written
  back with `If-None-Match: *` (`exists` when one is there again), then the lists and
  the kept contact with `If-Match` of `merge_etag`, so nothing changed since is written
  over (`changed`). Parts put back lose their copies; a part that could not be put back
  is released as an ordinary copy (role 0) that Restore can still use. The releases and
  removals are settled in one transaction at the end (`settle_merge_undo`), so a store
  error cannot leave a released copy and a removed one half done. Every part and
  how it ended is answered (`restored`, `untouched`, `changed`, `gone`, `exists`,
  `unavailable`). If the audit write fails after the merge or Undo wrote to the server,
  the result is still answered and the failure logged (`contacts_merge_audit_failed`).
- **Known limits.** Recently Deleted's caps (`MAX_DELETED_PER_ACCOUNT`,
  `MAX_DELETED_BYTES_PER_ACCOUNT`) drop the oldest copies, merge copies included; a merge
  whose kept copy went cannot be tried again or undone (the server's cards are
  untouched). A server that rewrites card bodies on save (and answers no ETag the merge
  can match) leaves the merge's own save looking `changed`: Try Again stops there and
  Undo releases that copy rather than writing over the server's version.
- **Routes** (`api/contacts_merge.rs`): the duplicates GET is counted in
  `mail_contacts_duplicates` (with `contactId`, in `mail_contacts_read`), the other GETs
  in `mail_contacts_read`, the POSTs in `mail_contacts_write`; the ids are checked before the work (another
  person's id or merge is `404`); bodies at most 16 KiB. Audit `mail.contacts_merged`
  (`count`, `lists`, `finished`, `copyOnly` or `retried`) and `mail.merge_undone`
  (`restored`, `left`): account and book, counts only, never a name or an address.

  | Route                                                                      | Body / result                                                            |
  | -------------------------------------------------------------------------- | ------------------------------------------------------------------------ |
  | `GET /mail/accounts/{accountId}/contact-duplicates?hidden=true&contactId=` | `DuplicatesView`                                                         |
  | `POST /mail/contact-duplicates/hidden`                                     | `{contactIds, hide}` → `{changed}`                                       |
  | `POST /mail/contact-merges/preview`                                        | `{contactIds}` → `MergePreviewView`                                      |
  | `POST /mail/contact-merges`                                                | `{keepId, otherIds, revisions, choices?, copyOnly?}` → `MergeResultView` |
  | `POST /mail/contact-merges/{mergeId}/finish`                               | → `MergeResultView`                                                      |
  | `POST /mail/contact-merges/{mergeId}/undo`                                 | → `{parts}`                                                              |

  The choice fields are `nameId`, `nicknameId`, `companyId`, `birthdayId`, `noteId`,
  `photoId` and `bothNotes` (named `…Id` so the desktop contract test turns them into
  numbers). `DeletedContactView` gains `mergeId` and `mergeKept`.

- **Desktop commands** (`commands/contacts_merge.rs`): `mail_contact_duplicates`,
  `mail_hide_duplicates`, `mail_merge_preview`, `mail_merge_contacts`,
  `mail_merge_finish`, `mail_merge_undo`, with numeric ids, in the server's order of
  checks.
- **Web**: `contacts/MergeFlow.tsx` (Find Duplicates as `DUPLICATES_BOOK` in the books
  pane and the list's "…" menu, the merge dialog with a table on a computer and one
  block per field on a phone, the steps dialog with Undo The Merge and Try The Last Step
  Again, "These Contacts Cannot Be Merged" with Copy Details Into), `mergeModel.ts`
  (fields, starting choices, the Result row, step and undo texts), the card's
  Possible Duplicate line and Merge With… (`ContactCard.tsx`), Merge… on the choose bar,
  the 10 s Undo note and Undo Merge in Recently Deleted (`ContactsView.tsx`). The fake
  server (`fakeContacts.ts`, `withDuplicates`, `mergeStopNext`) merges like the engine.
- **Tests.** Engine: `contacts/merge_tests.rs` (keys, groups, hidden groups, the merged
  card) and the fake-DAV tests in `dav/contacts_merge_tests.rs` (the writing order and
  headers, Recently Deleted marks, undo with `If-None-Match: *` first, a contact
  changed on the server, a half-done merge finished and undone after a change,
  read-only refused, copy only). Server: `tests/contacts_merge.rs` (the flow and its
  audit, another person's ids, CSRF). Desktop: the contract tests. Web:
  `ContactsMerge.test.tsx`, `mergeModel.test.ts`, and the contract tests.
- **Not tried against a real SOGo server.** How SOGo answers `If-Match` on a merged
  card, keeps the unknown lines copied in, and treats a SOGo list (`.vlf`) whose
  `CARD` line was repointed is assumed, as for contact writes.

### Contacts (Round Three)

"Lists shown and used as recipients, read-only" (`design/mockups/contacts.html`,
round three, view 4). Nothing about a list is ever written.

- **Engine.**
  - **Reading a vCard list** (`contacts/vcard.rs`): a card is a list when `KIND` (or
    Apple's `X-ADDRESSBOOKSERVER-KIND`) is `group`; its `MEMBER` /
    `X-ADDRESSBOOKSERVER-MEMBER` lines are members. A `mailto:` member is a plain
    address (checked like any address); anything else is a card's `UID`, compared by
    `uid_key` (`urn:uuid:` dropped, unescaped, lower case, at most `MAX_UID_CHARS`; a
    value with spaces or empty is unusable and counted as not found). Every card's own
    `UID` is indexed as `uid_key` too.
  - **Reading a SOGo list** (`read_vlist`, chosen by the first line `BEGIN:VLIST`;
    `text/x-vlist`, which the sync now accepts): what a list made in SOGo's web
    interface is stored as. `FN` is its name, `UID` its `UID`, `NICKNAME` and
    `DESCRIPTION` its nickname and note; each `CARD;EMAIL=…;FN=…:<file name>` line is
    a member (`CardMember::Reference`): the card stored under that file name in the
    same book (`file_key`: the last path part, percent-decoded, lower case, at most
    `MAX_UID_CHARS`, no spaces or hidden characters), with the address (checked) and
    name (cleaned) the list saved. The same rules as the vCard reader: unfolded on
    bytes, UTF-8, at most `MAX_LINES`, checked positions only, anything nested
    unreadable; parsed outside the store writer, inside `catch_unwind`.
  - **Members, each once** (both forms): a member named again (a `UID` or file name
    in another case, the same address in another case) counts once, also past the cap;
    at most `MAX_MEMBERS` = 1,000 are kept, the rest counted as `more`.
  - **Storage** (migrations 15 and 16, append-only): `contact_index` gains `uid_key`
    and `file_key` (each indexed per address book), `member_count`, and `readable`;
    `contact_members` holds each member of a list in order (`uid_key`, `address`,
    `file_key`, and `name` for a SOGo member), deleted with its item (and named in
    `delete_account_dav`). Each member row counts `MEMBER_ROW_BYTES` = 56 plus its
    texts toward the DAV caps, and each card its file name.
  - **Indexing again on upgrade** (`Store::reindex_contacts`, run when the store
    opens after a migration set `contacts_reindex` in `meta`): every stored card is
    indexed again from its stored text, so nothing is emptied or downloaded again and
    contacts, completion, lists and the saved-name and look-alike checks keep working
    across the upgrade. In steps of at most 200 cards and 8 MiB, each read before its
    write transaction (`index_row_guarded`); each card's size is counted again. It may
    take `REINDEX_TIME` = 120 s; the cards not reached by then are dropped and their
    books' sync state reset (the next sync fetches them). Stopped half way, it goes on
    at the next open; the flag is cleared at the end.
  - **Members are looked up in the list's own address book only**
    (`Store::list_members`), never another book or account, and only when exactly one
    card there carries the `UID` or file name (two cards: not found, so no second card
    can take a member's place). A member that is a list (a list inside a list, or the
    list itself) is `nested`: never expanded, left out, not counted as not found. A
    SOGo member whose card is gone, cannot be read, or is named twice falls back to
    the saved address and name, shown and used as a plain address. A `mailto:` member
    is the contact of the book with that address when exactly one person has it.
    `ContactQuery.show` (`ContactShow::{All, People, Lists}`) picks rows; completion
    adds a `lists` group (`complete_lists`: name words only, hidden books left out, at
    most the request's limit); the sender check and the look-alike check use people
    only. SOGo lists are lists everywhere (rows, Show, counts, completion, recipients).
  - **Refused writes.** Update, copy and delete check the list first (`NotEditable::List`,
    wire `"list"`, before `read_only_book`), so a list in a read-only book still says
    `list`; a delete with a list among its ids deletes nothing. Restore is unchanged.
    **Export** writes the stored card byte for byte, vCard lists included; a `.vcf`
    holds vCards only, so SOGo lists are left out and counted in `skipped`.
  - **Recipients** (`contact_recipients`): 1 to `MAX_RECIPIENT_IDS` = 500 ids
    (more: `InvalidInput`, 422), duplicates dropped; every id is checked first (one
    foreign or missing id is `NotFound`, nothing else is told). A person gives their
    first address; a list gives each member's address in order, each address once by
    `address_key`. Bounds: each list gives at most its first 1,000 members (the rest
    are `more`); the request looks at most `MAX_RECIPIENT_MEMBER_ROWS` = 5,000 list
    members in all (found or not) and stops at `MAX_RECIPIENTS` = 1,000 addresses:
    either sets `truncated`, and the ids after that point are left out. A list past
    its cap does not stop the people chosen after it. The read runs under
    `RECIPIENTS_TIMEOUT` = 3 s (`Error::Timeout`, `504 mail_server_timeout`).
    `withoutAddress` counts people and members with no address, `notFound` members not
    found, `nested` members that are lists.
- **Server routes.** `POST /mail/contacts/query` takes `show` (`all` default,
  `people`, `lists`); `ContactSummaryView` gains `list` and `members`;
  `ContactView` gains `list` (`ListView {members: [{contactId, name, address}],
notFound, nested, more}`, null for a person); `CompletionView` gains `lists`
  (`[{contactId, name, members, bookName}]`). New: `POST /mail/contacts/recipients`
  (`{ids}` → `RecipientsView {recipients: [{name, address}], withoutAddress,
notFound, nested, more, truncated}`), `Access::Mail`, counted first in a window of
  its own (`mail_contacts_recipients`, 60 a minute: each request may look at 5,000
  members), then the body (`deny_unknown_fields`), then the ids (`422
validation_failed` `required` / `too_many`, then `404 not_found` for any foreign
  id). It changes nothing, so no audit entry. Guards: `tests/routes.rs`, the id sweeps
  in `tests/mail.rs` and `tests/mail_security.rs`.
- **Desktop command** `mail_contacts_recipients` (`{request: {ids}}`), registered in
  `build.rs`, `lib.rs` and `capabilities/default.json`, in its own window
  (`contacts_recipients`, 60 a minute, `limits.rs`); the contract tests cover its
  shapes.
- **Web.** `contacts/ListCard.tsx` (the list's card: members, plain addresses, the
  not-found and more notes, New Message To List, Edit List `aria-disabled` with its
  tooltip); `ContactsView.tsx` (the Show control, list rows and tag, **No Lists
  Here**, lists among several chosen: New Message To All expands them through
  `contactRecipients`, Delete is off and the Delete key skips lists);
  `compose/RecipientField.tsx` (the Lists group, `MAX_LIST_SUGGESTIONS` = 2, shown
  only when the client has `contactRecipients`; a picked list adds its members as
  chips and announces what was added and left out). `http.ts` reads an older
  server's missing `list`, `members` and `lists` as a person, 0 and `[]`. The fake
  (`fakeContacts.ts`) has two lists behind `FakeContacts.withLists` (off by default
  so earlier counts stay; the development server turns it on), `FakeContacts.addList`
  for tests, and answers recipients as the engine does (400 shape, 422, 404, then the
  expansion with the same caps, `nested`, `more` and `truncated`).
- **Tests.** Engine: `contacts/tests.rs` (parsing, `uid_key`), `store/tests.rs`
  (migrations 15 and 16 on a store with cards, indexed again in place; indexing past
  its time), `dav/contacts_lists_tests.rs` (sync of lists, members in their own book
  only, show, completion, refused writes, recipients, a capped list followed by
  people, SOGo lists with a missing and an unreadable member card, hostile SOGo list
  text, lists inside lists and a list naming itself, a `UID` on two cards, `mailto:`
  members who are contacts, 500 lists of unknown members against the work bound) and
  `owner_tests.rs`. Server: `tests/contacts_lists.rs` (flow, SOGo list and the
  recipients window, read-only refusals with nothing written, another person's ids).
  Web: `contacts/ContactsLists.test.tsx`, the lists cases of
  `compose/RecipientField.test.tsx` and the round-three contract tests (including the
  fake's bounds).
- **Not tried against a real SOGo server**: the `VLIST` reader follows SOGo's stored
  format (`CARD` values are the member cards' file names in the same book).

### Calendar (Round One)

"Read" (`design/mockups/calendar.html`, round one): read-only calendars in the Day,
Work Week, Week, Month and Agenda views with the details pane, show/hide, the states,
and the phone agenda/day/month. Nothing is written to any calendar; the only write
is show/hide, kept by WeMailIt. User docs: [Calendar](calendar.md).

- **Engine** (`crates/wemailit-core/src/calendar/`, `engine/calendar.rs`,
  `store/calendar.rs`, migrations 10 and 11 in `store/migrations.rs`; 11 adds
  `calendar_events.event_key` and has calendars downloaded again).
  - `calendar/ical.rs` reads iCalendar: linear unfolding, quoted parameters, escapes,
    `BEGIN`/`END` nesting. Hostile input is bounded before work: `MAX_LINES` 60 000,
    a logical line of `MAX_LINE_BYTES` 256 KiB, `MAX_PARAMS` 24, `MAX_DEPTH` 4,
    `MAX_COMPONENTS` 2 000; anything else is `Unreadable` (`NotCalendar`, `TooLarge`,
    `Broken`, `NoEvent`), never a panic.
  - `calendar/tz.rs` resolves a `TZID`: an IANA name (jiff's bundled database,
    `tzdb-bundle-always`, so Windows needs no zone files), a prefixed one
    (`/mozilla.org/.../Europe/Berlin`), a Windows name (CLDR table), the
    `VTIMEZONE`'s `X-LIC-LOCATION`, else a POSIX rule built from its yearly
    `STANDARD`/`DAYLIGHT` rules, else its fixed offset. A zone that cannot be read
    makes the time floating. `calendar/time.rs` has the civil-day arithmetic (years
    1 to 9999) and DST-safe conversions (a time in the spring gap moves forward).
  - `calendar/rrule.rs` is WeMailIt's own expander, not the `rrule` crate (which
    would add the `chrono-tz` database and has no bound per call): `FREQ` DAILY,
    WEEKLY, MONTHLY, YEARLY with `INTERVAL`, `COUNT`, `UNTIL`, `BYDAY` (with
    ordinals), `BYMONTHDAY`, `BYMONTH`, `BYSETPOS`, `WKST`; at most `MAX_PERIODS`
    100 000 periods per call, `MAX_BY_VALUES` 64, `INTERVAL` at most 10 000. Anything
    else (`HOURLY`, `BYWEEKNO`, `BYYEARDAY`, a broken rule) is `Unsupported`: the
    event shows its first occurrence with a "repeats" note (`ruleUnsupported`).
    Only ASCII rule text is read (no slice can fall inside a character). Every
    period visited is paid for from a `Budget`: `ITEM_WORK` 200 000 per stored item,
    `RANGE_WORK` 1 000 000 shared by all events of one range query. A walk also
    stops after `empty_run_limit` periods in a row without a start (about 50 years)
    and at the first period after the window (`with_horizon`). `BY` lists are sorted
    and deduplicated; `BYSETPOS` values past the period's size are dropped, and a
    rule left with none, or a `BYMONTH`/`BYMONTHDAY` pair no month has, is
    `Unsupported`. A `COUNT` series is counted once when stored (`Indexed::last`);
    one too long to count, or a rule that never gives a second start, is shown at
    its first occurrence (`ruleUnsupported`).
  - `calendar/event.rs` builds the **range index** at sync time
    (`calendar_events`, one row per `VEVENT` with its span in UTC: floating and
    all-day spans widened by 15 hours either side, an endless series to
    `i64::MAX`; `data` and `details` are JSON). Changed occurrences
    (`RECURRENCE-ID`) are grouped with their series by `UID`; the series lists the
    starts they replace. `EXDATE` (also `VALUE=DATE`) and `RDATE` are applied. A
    range query reads only shown calendars' rows whose span overlaps, and expands
    them off the runtime (`spawn_blocking`); no stored item is parsed per request.
    The index's bytes count toward the DAV storage caps. Text is cleaned with the
    contacts' `clean_line`/`clean_multiline` (hidden and bidi characters) and capped
    (`MAX_SUMMARY_CHARS` 1 000, `MAX_DESCRIPTION_CHARS` 16 000, `MAX_ATTENDEES` 100);
    an organizer's or attendee's address is kept only when it is a plain `mailto:`
    address. The server colour is passed on only as a checked `#rrggbb`.
    Each row has a stable `event_key` (SHA-256 of `UID` and `RECURRENCE-ID`): a
    changed item updates its rows in place, so an event keeps its id. An item is
    read before the writer is taken (`spawn_blocking`), with a panic turned into
    `Unreadable::Broken` (`index_rows_guarded`; the contacts parser likewise); a
    `TZID` is resolved once per item (at most 50 per item, 200 observances per
    `VTIMEZONE`); a row's `data` over `MAX_ROW_DATA_BYTES` (32 KiB) drops its dates
    and shows the first occurrence only. A panic while the writer is held does not
    poison the store for good: the lock is taken back and an open transaction rolled
    back (`recover_writer`).
  - Limits per answer: a range of at most `MAX_RANGE_SECONDS` (62 days),
    `MAX_OCCURRENCES` 3 000 occurrences, `MAX_OCCURRENCES_PER_EVENT` 400,
    `MAX_RANGE_EVENTS` 20 000 index rows read and `MAX_RANGE_BYTES` 16 MiB of them,
    both shared fairly between the calendars (`fair_shares`: what a small calendar
    does not need goes to the others), and the shared `RANGE_WORK` (`truncated`
    says some were left out). At most `RANGES_PER_OWNER` (2) range queries of a
    person and `RANGES_ENGINE_WIDE` (8) in all run at once; another waits up to
    `RANGE_WAIT` (2 s), then is `Busy` (429 `rate_limited`).
  - Owner operations: `calendars`, `sync_calendars(account, wait)`,
    `calendar_sync`, `set_calendar_shown`, `calendar_events(EventQuery)`,
    `calendar_event`, `sync_calendars_in_background`. A calendar sync discovers
    the account's calendars (`DavKind::Calendar`, task-only ones left out) and syncs
    every shown one in a task of its own (a hidden calendar is not downloaded, and
    hiding one drops its items and sync state; the event route gives `NotFound`
    for it). One calendar that fails does not stop the others: the sync ends with
    the worst problem (`failed` > `unavailable` > `too_large_to_keep`) and lists the
    calendars in `CalendarSyncState::Finished::failed`; a refused sign-in, an
    unreachable host, or the account or owner storage limit stops it; a second request joins it. It
    takes the same per-owner turn as the contacts sync. The first sync the person
    asks for records consent (`dav_consent`, kind `calendar`): until then background
    sync never looks for calendars (`CalendarBackground::NotAsked`). Shared
    read-only calendars start hidden. Removing an account forgets its run and
    deletes its index rows; removing the owner's last account also deletes the
    consent. The fallback colour comes from the calendar id, not its place.
  - **Background.** After the account's mail sync and its contacts sync, in the
    same slot, one after the other, with the contacts intervals (15 minutes; 1 hour
    after a run that found nothing or failed).
- **Server routes** (`crates/wemailit-server/src/api/calendar.rs`), all
  `Access::Mail` through `MailAccess`; each request is counted first, then the id is
  checked (`set_shown` checks the calendar is the person's before the body), and
  another person's id is the same `404` as a missing or malformed one:

  | Route                                         | Body / result                                                                                                                          | Rate window                |
  | --------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------- | -------------------------- |
  | `GET /mail/calendars`                         | `CalendarsView` (passive when asked)                                                                                                   | calendar                   |
  | `POST /mail/accounts/{id}/calendars/sync`     | waits up to 2 s, then `CalendarSyncView`                                                                                               | calendar sync              |
  | `GET /mail/accounts/{id}/calendars/sync`      | `CalendarSyncView` (passive when asked)                                                                                                | calendar                   |
  | `POST /mail/calendars/{id}/shown`             | `{shown}` → `CalendarView`; showing a hidden one also starts the account's sync (without waiting) when the calendar sync window allows | calendar (+ calendar sync) |
  | `GET /mail/calendars/events?from&to&timeZone` | `EventRangeView` (passive when asked)                                                                                                  | calendar                   |
  | `GET /mail/calendars/events/{id}`             | `EventView` (passive when asked)                                                                                                       | calendar                   |

  Rate windows per person: calendar 300 a minute (`mail_calendar`), calendar sync
  20 in 5 minutes (`mail_calendar_sync`). The events query gives `422` for a
  missing or non-integer `from`/`to`, `to` not after `from` (`invalid`) or more
  than 62 days later (`too_long`), and a `timeZone` that is not a known IANA name of
  at most 64 characters. No event data is logged.

- **Desktop commands** (`commands/calendar.rs`): `mail_calendars`,
  `mail_calendar_sync`, `mail_calendar_sync_status`, `mail_calendar_set_shown`,
  `mail_calendar_events`, `mail_calendar_event`, with the server's shapes and
  checks, the same rate windows (`limits.rs`: `calendar`, `calendar_sync`), main
  window only. The views are the server's, field for field (`contract_tests.rs`
  checks them against `api/openapi.json`).
- **Web** (`web/src/calendar/`): the window, its views and the details pane; event
  text is rendered as text only, links only from a validated `http`/`https` value;
  `web/src/api/fakeCalendar.ts` (`FakeServer.calendar`: `nextOutcomes`,
  `holdRunning`, `runningPolls`, `forbidden`, `empty`, `throttleNext`,
  `failEvents`). New tokens are in the marked calendar group of `tokens.css`.
- **Fakes and tests.** `FakeContacts` also serves calendars (`add_calendar`,
  `put_event`, `delete_item`). Engine: `cargo test -p wemailit-core calendar` (the
  parsing table: zones, DST, all-day, floating, each rule part, `EXDATE`/`RDATE`,
  changed occurrences, hostile input and caps) and the calendar sync tests in
  `dav/tests.rs`; `owner_tests.rs` covers every new operation. Server:
  `tests/calendar.rs` (sync, listing, ranges, details, show/hide, states,
  isolation, validation and CSRF, rate limits, background sync after mail) and the id
  sweeps in `tests/mail.rs` and `tests/mail_security.rs`.
- **Not tried against a real SOGo server.**

### Calendar (Round Two)

"Write" (`design/mockups/calendar.html`, round two): the event editor (no attendees),
one occurrence or the series, delete with confirmation and Recently Deleted,
"Changed Elsewhere", reminders and Settings → Calendar. Meetings stay read-only
(round three). User docs: [Calendar](calendar.md#adding-and-changing-events).

- **Engine.**
  - `calendar/edit.rs`: the editor's view of a stored event (`EventFields`,
    `EditScope` single/series/occurrence, the `LOCKABLE` fields: whatever cannot be
    carried faithfully is locked: styled descriptions, seconds, `RDATE`, several or
    absolute `VALARM`s), the field checks with the server's codes (`required`,
    `date`, `time`, `time_zone`, `skipped_time`, `end_before_start`, `too_long`,
    `control_characters`, `repeat`, `reminder`, `not_editable`,
    `series_exceptions`, `revision`) and the writer. A change rewrites only the
    lines of the changed fields (`MAX_EDIT_LINES` 20 000); everything else stays byte
    for byte. New events carry `VERSION:2.0`, `PRODID` (`PRODID` constant), `UID`,
    `DTSTAMP`, `SEQUENCE`; text is escaped and folded; times use `TZID` with a
    `VTIMEZONE`; all-day events `VALUE=DATE` with an exclusive end. Control and
    direction characters are refused (`\n` only in the description). "This Event
    Only" writes a `RECURRENCE-ID` override, deleting one day adds an `EXDATE`, both at
    the occurrence's exact instant in its zone; "All Events" moves the overrides and
    `EXDATE`s by the same shift (an `EXDATE;VALUE=DATE` or `RECURRENCE-ID;VALUE=DATE`
    of a timed series stays a date and moves by the difference of the start days
    only). Unsupported rules are not editable. A component with a `RECURRENCE-ID`
    (also a changed day stored without its series) has `repeat` locked, and the
    writer refuses to put a rule into it. A new override and a Recently Deleted copy
    of a changed day always carry a `DTSTAMP` (added when the source had none).
  - Checks are of the **changed fields only** (`check` compares with the stored
    editor): an event made elsewhere without a title, without `DTEND`, or with times
    WeMailIt would not make stays editable in its other fields, and a change that
    does not touch the times writes no `DTEND`. Dates and times are ASCII digits only
    (`+1`, `-5` refused).
  - A **rule made elsewhere** (`Repeat::Kept`) moved with its series: its `UNTIL` is
    rewritten by the same days in the form RFC 5545 asks for the new start (`DATE` for
    an all-day start, else UTC), so the last day stays the last day
    (`moved_until`). A kept rule with times of its own (`BYHOUR`, `BYMINUTE`,
    `BYSECOND`, sub-daily `FREQ`) or an `UNTIL` WeMailIt cannot read locks `start`,
    `end` and `allDay`. An `UNTIL` earlier in its day than the start (`…T000000Z` of a
    09:00 series) shows the day before (`until_day`).
  - Written text: a stored `TZID` holding `:`, `;` or `,` is quoted; one with `"` or a
    control character locks the times. New properties go before the first child
    component (`VALARM`), never after it. The edit reader refuses (`unreadable`) a
    folded line after an empty one, where the index reader would join it differently.
    `VTIMEZONE`s use the yearly-rule form only when that year's two changes follow a
    rule the next year keeps; otherwise every change from the year before to three
    years after, after the offset in force before.
  - **Changed days.** Opening, saving or deleting a day of a series that is changed on
    its own (also when a `412` shows it changed meanwhile) answers that day's own
    editor (scope `occurrence`, its own event id, `seriesEventId`, `occurrence`
    `null`), never the series'. Deleting a changed day keeps it first under Recently
    Deleted as an event of its own (`detached_occurrence`: the override with a new
    `UID`, no `RECURRENCE-ID` or rule, the item's `VTIMEZONE`s) at a new address in
    the calendar; no copy, no delete. A changed day stored without its series is
    deleted as a whole item, with its copy. Restore puts a copy back only inside its
    own calendar (same account and host, `href` under the calendar's). The copy of a
    changed day remembers its series' item and the day's event key (`origin_href`,
    `origin_key`, migration 14): restore first reads the series from the server and,
    while that day is still in it (a delete that got no answer and did not happen),
    answers `exists` and drops the copy instead of making a duplicate; when the
    series cannot be read it answers `unavailable` and keeps the copy. Once a restore
    `PUT` succeeded, storing the item here, dropping the copy and finding the new id
    are best effort (logged), so the answer is always `restored` and audited.
  - `calendar/write.rs` and `engine/calendar_write.rs`: the owner operations
    (`calendar_event_editor`, `create_calendar_event`, `update_calendar_event`,
    `delete_calendar_event`, `deleted_calendar_events`, `restore_calendar_events`,
    `calendar_settings`, `set_calendar_settings`, `calendar_reminders`,
    `set_reminder_state`, and `check_calendar` / `check_calendar_event` for the
    id-first checks). Only calendars the stored sync state says are writable;
    create with `If-None-Match: *`, change and delete with `If-Match` on the stored
    etag; `412` is `Changed` with the event fetched again; a `PUT` answer without an
    etag (SOGo) is normal and the item is fetched again. Parsing runs outside the store
    writer, in `catch_unwind`, with the DAV budgets and caps (`MAX_EVENT_ITEM_BYTES`
    1 MiB). A whole delete stores the Recently Deleted copy before the `DELETE`; no
    copy, no delete (`CopyNotKept`). Rule expansion (`refuse_early`,
    `editor_for`, `closed_occurrence`) runs on the blocking pool in `catch_unwind`.
    A save that changes nothing writes nothing (`Saved { changed: false }`).
    Reminders: at most `MAX_REMINDERS` (200) in a window of at most 8 days, snooze up
    to 7 days; read-only calendars do not remind. A poll takes a range turn (as the
    views) and one work budget (`RANGE_WORK`), shared fairly: each row gets an equal
    part of what is left when its turn comes, and a row that needs less leaves the
    rest to the rows after it, so costly rows can cut only their own reminders, never
    the one due now of a cheap row (an old daily series is cheap: its expansion
    jumps to the window); the store reads only rows with a `VALARM` that
    have not ended, or with a snooze (`calendar_reminder_rows`), and the states in one
    query; each row is expanded only where its reminders can fall in the window;
    reminders of occurrences already over are left out (missed ones show while the
    event is on), and the answer is newest first, so old ones never crowd out the one
    due now.
  - Migration 13 (`store/migrations.rs`): `calendar_deleted` (30 days, at most 1000
    copies and 64 MiB per account), `calendar_settings` (JSON) and
    `calendar_reminders` (dismissed and snoozed); calendar items are fetched again
    so their `VALARM`s are indexed. Migration 14 adds `origin_href` and `origin_key`
    to `calendar_deleted` (the series of a changed day's copy).
- **Server routes** (`crates/wemailit-server/src/api/calendar_write.rs`). Order: rate
  limit, then every id (path and body) checked as the person's, then the body; a
  foreign, missing or malformed id is the same `404`. Writes are never passive; CSRF as
  on every route. Read-only calendars, meetings, cancelled events and unsupported
  series are `422 mail_action_refused`; field problems `422` with `fields`.

  | Route                                               | Answer                                                                                                               | Window                    |
  | --------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------- | ------------------------- |
  | `GET /mail/calendars/events/{id}/editor?occurrence` | `EventEditorView`                                                                                                    | calendar                  |
  | `POST /mail/calendars/{id}/events`                  | `EventSaveView`                                                                                                      | calendar write            |
  | `PUT /mail/calendars/events/{id}`                   | `{occurrence?, revision, base, fields}` → `EventSaveView` (`saved`, `changed` with `current`, `gone`)                | calendar write            |
  | `POST /mail/calendars/events/{id}/delete`           | `{occurrence?, series, revision}` → `EventDeleteView` (`deleted`, `changed`, `gone`, `unavailable`, `copy_not_kept`) | calendar write            |
  | `GET /mail/calendars/deleted`                       | `DeletedEventView[]`                                                                                                 | calendar                  |
  | `POST /mail/calendars/deleted/restore`              | `{ids}` (at most 50) → `EventRestoreView[]`                                                                          | calendar write            |
  | `GET` / `PUT /mail/calendar-settings`               | `CalendarSettingsView`                                                                                               | calendar / calendar write |
  | `GET /mail/calendars/reminders?from&to&timeZone`    | `ReminderView[]` (always passive)                                                                                    | calendar                  |
  | `POST /mail/calendars/reminders/state`              | `{eventId, occurrence, action, until?}` → `204`                                                                      | calendar write            |

  Calendar write: 60 a minute per person (`mail_calendar_write`). Audit:
  `mail.calendar_event_created`, `_changed`, `_deleted` with the person, account and
  calendar, never event content. Every change written on the mail server is recorded
  (also one not stored here, and a delete answered `unavailable`, which may have
  happened), from the account and calendar looked up before the write; a save that
  changed nothing and `gone` are not. An audit entry that cannot be written after the
  write is logged (`calendar_audit_failed`), never answered as a failure, so a client
  retrying a create does not make a second event. Tests: `tests/calendar_write.rs`; every route is in the reviewed lists of
  `tests/routes.rs` and the id sweeps of `tests/mail_security.rs` (a second person's
  ids).

- **Desktop commands** (`commands/calendar_write.rs`, table above): the server's
  shapes, checks and order (rate window → engine → id → body; `limits.rs`:
  `calendar_write`, 60 a minute), main window only; `contract_tests.rs` checks the
  views against `api/openapi.json`. `window_request_attention` (`commands/window.rs`,
  capability `allow-window-request-attention` only) flashes the main window's taskbar
  button (`request_user_attention`, informational) when a reminder shows while the
  window is not in front; the web client calls it from `Reminders.tsx` in the desktop
  app only (`DesktopHost.requestAttention`).
- **Web** (`web/src/calendar/`): `eventEdit.ts` (wall-clock arithmetic in a named
  zone, presets, the editor's checks with the server's codes, conflict rows),
  `CalendarWrite.tsx` (editor, one-or-series question, delete, Changed Elsewhere,
  Recently Deleted; full-screen sheet on a phone), `Reminders.tsx` (the notices,
  polled once a minute with `X-Passive-Request`; a browser notification only when on
  and already allowed), `settings/CalendarSettingsPage.tsx` (asks for notification
  permission only on the person's tick). Drafts use the shared "Discard Your
  Changes?" dialog and the desktop close guard. The fake (`fakeCalendar.ts`) mirrors
  the server: `changedElsewhere`, `failWrites`, `noDeletedCopy`, read-only and locked
  fields, the validation codes. Tests: `eventEdit.test.ts` (Europe/Berlin and
  America/New_York clock changes, independent of the machine's zone),
  `CalendarWrite.test.tsx`, `Reminders.test.tsx` and the round-two contract tests.
- **Not tried against a real SOGo server**: writing was tested only against the
  SOGo-shaped fake (`FakeContacts` in the engine, `fakeCalendar.ts` in the web
  client).

### Calendar (Round Three)

"Meetings" (`design/mockups/calendar.html`, round three): attendees in the editor,
answers in the calendar, the invitation card in the mail reader (new, current, updated,
cancelled, a reply to yours, in Junk). User docs: [Calendar](calendar.md#meetings).

- **Who sends what.** Organizer side: the calendar server (SOGo, RFC 6638 implicit
  scheduling) sends invitations, updates and cancellations; WeMailIt only writes
  `ORGANIZER` / `ATTENDEE`. Attendee side: a copy the server put in the calendar gets
  the account's `PARTSTAT` written and the server sends the answer
  (`RepliesBy::Server`). An invitation added from a mail gets
  `SCHEDULE-AGENT=CLIENT` on `ORGANIZER` (the server never also sends) and WeMailIt
  sends an iMIP `METHOD:REPLY` itself (`RepliesBy::Wemailit`) through
  `send_with_calendar` / `compose_with` (`CalendarPart`, multipart/alternative with
  `text/calendar; method=REPLY`): the same draft and transport checks as any send, only
  to the organizer. Unticking "Send A Reply" on a server copy sets the CLIENT marker
  and sends nothing. Never both.
- **Engine.**
  - `calendar/edit.rs`: `EventFields.attendees` (mailto addresses, at most
    `MAX_ATTENDEES` 100; `check_attendees` codes `not_editable`, `too_many`,
    `invalid_address`, `own_address`, `duplicate`); locked for non-mailto attendees,
    more than 100, or an occurrence. New attendees are written
    `ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=TRUE`, `ORGANIZER` is added when
    missing, and kept attendees are reset to `NEEDS-ACTION` when the times or the repeat
    change. Only meetings organized by someone else are refused (`meeting`).
    `meeting_of` gives the facts (organizer, invited, cancelled, answer, CLIENT marker).
  - `calendar/itip.rs` reads `text/calendar` / `application/ics` parts of a mail (at
    most `MAX_PARTS` 4 of `MAX_PART_BYTES` 512 KiB, inside `catch_unwind`):
    `REQUEST`, `CANCEL`, `REPLY` (anything else, several UIDs, no `VEVENT`: not read).
    `cleaned_item` makes the item stored from an invitation (one UID's `VEVENT`s and
    `VTIMEZONE`s, `METHOD` dropped, `DTSTAMP`/`VERSION`/`PRODID` added, checked by the
    indexer and the 1 MiB item cap). `with_answer`, `without_scheduling`
    (`SCHEDULE-AGENT=NONE` on every other attendee), `reply` (built from scratch, never
    from the invitation's lines; comment at most 500 characters) and `updated_item`
    (keeps the answer unless the time moved, keeps the CLIENT marker). `is_newer`:
    higher `SEQUENCE`, or the same with a later `DTSTAMP`.
  - `calendar/meeting.rs` and `engine/calendar_meeting.rs`: `message_invitation`
    (the card: kind, sender versus organizer, conflicts, tally, actions and the
    reason), `answer_invitation`, `update_from_invitation`, `remove_from_invitation`,
    `answer_calendar_event`. `decide` turns the facts into actions: nothing in Junk,
    nothing when the sender is not the organizer (for a reply: not the attendee),
    nothing for one day of a series unless new, updates only when newer, removal only
    when the cancellation is not older than the copy. Every action reads the card again
    and checks the revision before writing.
  - Deletes gain `tell` (`WholeDelete`): your meeting, `false` → the item is first
    written with `SCHEDULE-AGENT=NONE` on the attendees (`If-Match`), then deleted;
    an invitation → whole only, `Schedule-Reply: T` (server copy) or a decline sent by
    WeMailIt and `Schedule-Reply: F` (CLIENT copy); a cancelled event →
    `Schedule-Reply: F` (`DavRequest::schedule_reply`, `DavSession::delete_with`).
  - The range index (`Indexed`) gains the organizer (`o`), the answers (`pp`) and the
    CLIENT marker (`sc`): ranges leave out declined meetings and carry `my_answer`,
    reminders skip declined ones, details carry `role`, `my_answer`, `replies_by` and
    `revision`. Migration 17 adds `calendar_events_key` and sets the
    `calendar_reindex` meta key; `Store::reindex_calendar` indexes stored items again
    on open (in batches, time-bounded), keeping event ids (reminder states survive).
- **Server routes** (`crates/wemailit-server/src/api/calendar_meeting.rs`); order:
  rate windows → path id (`404`) → body → body ids (`calendarId`, `404`) → refusals
  (`422 mail_action_refused`) → field problems → revision (`changed`) → write.

  | Route                                         | Request → answer                                                                                               | Rate windows                                                             |
  | --------------------------------------------- | -------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------ |
  | `POST /mail/calendars/events/{id}/answer`     | `{answer, revision, sendReply}` → `EventAnswerView` (`reply`, `replyError`, `sent`)                            | calendar write; the engine checks the sending limits when WeMailIt sends |
  | `GET /mail/messages/{id}/invitation?timeZone` | `MessageInvitationView` (never passive; changes nothing)                                                       | calendar                                                                 |
  | `POST /mail/messages/{id}/invitation/answer`  | `{answer, sendReply, comment, calendarId, revision}` → `InvitationActionView` (`reply`, `replyError`, `added`) | calendar write; as above                                                 |
  | `POST /mail/messages/{id}/invitation/update`  | `{revision, confirmUnverified}` → `InvitationActionView`                                                       | calendar write                                                           |
  | `POST /mail/messages/{id}/invitation/remove`  | `{revision, confirmUnverified}` → `InvitationActionView`                                                       | calendar write                                                           |

  `answer` is a string: anything but `accepted`, `tentative`, `declined` is
  `422 validation_failed` on `answer` (server, desktop and fake alike), checked right
  after the body. `DeleteEventRequest.tell` (default `true`). `EventFieldsView.attendees`,
  `OccurrenceView.myAnswer` / `declined`, `EventView.role` / `myAnswer` / `declined` /
  `repliesBy` / `revision`, `EventEditorView.sendsUpdates`, `MailMessageView.hasInvitation`
  (from `BODYSTRUCTURE`, migration 18; left out for messages stored before), and
  `?showDeclined=true|false` on the range (anything else: `422` on `showDeclined`). Audit:
  `mail.calendar_event_answered`, `mail.invitation_answered`, `_updated`, `_removed`
  with the account, the answer and the outcome, never text of the event or mail.
  Tests: `tests/calendar_meeting.rs` (outside invitation, spoofed sender, answering in
  the calendar, delete with `tell`), and every route in `tests/routes.rs`,
  `tests/mail.rs` and `tests/mail_security.rs`.

- **Desktop commands** (`commands/calendar_meeting.rs`): `mail_calendar_event_answer`,
  `mail_message_invitation`, `mail_message_invitation_answer`,
  `mail_message_invitation_update`, `mail_message_invitation_remove`, with the server's
  shapes, checks and order (`limits.rs`: `calendar_write` and the sending limits).
- **Web**: `calendar/AttendeeBox.tsx` (the chip box), the answer bar and the meeting
  lines in the details (`CalendarParts.tsx`), the delete questions
  (`CalendarWrite.tsx`), `mail/InvitationCard.tsx` in the reading pane. The fake
  (`fakeCalendar.ts`) serves invitations as messages m20 to m26 with
  `withInvitations`. Tests: `CalendarMeetings.test.tsx`, `InvitationCard.test.tsx`,
  `fakeCalendar.test.ts` and the round-three contract tests.
- **Fixes after review** (code review and security review of round three):
  - **What a mail is trusted for** (`calendar/sender.rs`). A card acts only when the mail
    has exactly one `From`, equal (case-insensitive address) to the organizer (a reply:
    the attendee), and every changed day of an update names the same organizer.
    `senderVerified` comes only from the **topmost** `Authentication-Results` header whose
    authserv-id is the account's own IMAP or SMTP host: `dmarc=pass`, or `dkim=pass` with
    a `header.d` aligned (relaxed) with the `From` domain. Every other header, and
    anything a sender can add below it, is ignored. Unverified: the card says so, and
    Update and Remove need `confirmUnverified: true` (else `422` on that field); answers
    need no confirmation (they go to the organizer only). The display name, `Sender`,
    `Reply-To` and the invitation's own text are never trusted for anything.
  - **What is stored from an invitation.** The sender's `VALARM`s are dropped (from a new
    invitation and from an update); an update keeps the person's own reminder from the
    copy, and never takes an answer the sender wrote for the person: the stored answer
    is the copy's, or `NEEDS-ACTION` when the time changed or the copy was unanswered.
    Update My Calendar sends nothing and is offered only for copies WeMailIt answers
    itself (`SCHEDULE-AGENT=CLIENT`): the calendar server updates its own copies.
  - **Finding your copy.** Only the mail's account, only the person's own calendars
    (`dav_collections.shared`, migration 18, from `DAV:owner`), hidden ones included,
    ordered (writable first, then by id) so the same card always names the same copy.
    When none is stored, the calendar server is asked by UID (`calendar-query`, at most
    8 calendars, 4 items each, 10 s; a timeout is `mail_busy`) before the card says New;
    a lookup error is an error, never New. A copy under Recently Deleted keeps an old
    invitation from being New again (it shows with no actions and says why). An
    invitation older than the copy is `kind: "current"` with `outdated: true`, nothing
    offered. A cancellation applies when its `SEQUENCE` is higher, or equal with a later
    or equal `DTSTAMP`. REPLY and CANCEL without `DTSTART` are read (`timesKnown: false`
    when no copy gives the times). Answering in a calendar shared with you is refused.
  - **One day of a series.** A new invitation for one day whose series you do not have
    can be answered and is added as an event of its own. Every other one-day invitation
    (an update, a cancellation, or one whose series you have) is shown only: answer it
    in the calendar.
  - **Attendees.** The `ATTENDEE` lines are rewritten only when the list changed
    (otherwise kept byte for byte); more than 100 stay locked and intact; your own
    answer is found by scanning every line (not only the first 100); attendee changes
    reach the days changed on their own too. `SEQUENCE` goes up only for significant
    changes (the times, the repeat or the place, RFC 5546 2.1.4), not for a
    title, description, attendee list or reminder. `EventEditorView.sendsUpdates`: saving can send anything
    (attendees, or attendees can be added).
  - **Sending limits.** Every write that makes someone be told is checked against and
    counted in the person's sending limits by the engine (`SendGate`, `SendBudget`; the
    server's `RouteBudget` and the desktop's `HostBudget` keep the limit's own `429`):
    create (each attendee), update (`people_told`: everyone invited plus those added, for
    any change of a meeting with attendees; conservative, since SOGo decides itself
    whether to send), delete with `tell` (your meeting: its attendees; an invitation
    WeMailIt answers: one decline, counted on Deleted and on Gone), restore of your
    meeting (its attendees) and every answer WeMailIt sends (one). An answer the calendar
    server sends is not counted.
  - **Outcomes.** `reply`: `sent`, `not_sent`, `failed` (`replyError`; the calendar was
    still written), `by_server`; `sent` is kept (`reply` `sent` or `by_server`). A new
    invitation declined without a reply is `not_added` (nothing added, nothing sent);
    `added` says whether something was added. All-day conflicts are compared by the
    viewer's local days (`timeZone` on the card's GET, else Settings → Calendar's zone,
    else UTC); conflicts carry `startDate` / `endDate`.
  - Tests: `calendar/itip_tests.rs`, `calendar/edit_tests.rs`, `calendar/sender.rs`,
    `dav/meeting_tests.rs` (sender rules, copy lookup, shared calendars, Recently
    Deleted, older cancellations, one-day, sending limits, outcomes),
    `imap/session.rs` (`a_calendar_part_is_seen_in_the_structure`), server
    `tests/calendar_meeting.rs` (string answers, `timeZone`, `hasInvitation`,
    `showDeclined`, `confirmUnverified`), desktop `commands/calendar_meeting.rs`, and
    `web/src/api/fakeCalendar.test.ts` for the fake's parity.
- **Clippy allows in round three** (counted, each with its reason): 18 `clippy` allows
  and one `dead_code`. `too_many_lines` 7 (`compose_with`, `delete_calendar_event` and
  `delete_whole` in `engine/calendar_write.rs`, `invitation_context` and
  `answer_invitation` in `engine/calendar_meeting.rs`, two scenario tests);
  `struct_excessive_bools` 9 (`edit::Meeting`, the range facts in `event.rs`, the
  actions and card structs in `meeting.rs`, the `decide` facts, and the server's and the
  desktop's two views each); `needless_raw_string_hashes` 1 (`itip_tests.rs`, fixtures);
  `missing_errors_doc` 1 (the server's `calendar_meeting.rs` routes, as its other route
  modules); `dead_code` 1 (`InvitationQuery`, which only documents the query).

#### Needs A Real SOGo Test

Everything above was tested only against the SOGo-shaped fake (`dav/fake.rs`) and the
fake mail servers. These are **assumptions**, marked in the code where they are made;
check each against a real Mailcow (SOGo) with two mailboxes, A and B, on the same
server, and a third address C outside it:

1. **`SCHEDULE-AGENT=CLIENT` stops the server sending** (`itip.rs`, `cleaned_item`). C
   invites A by mail; A accepts on the card. Check that C gets exactly one `REPLY`
   (WeMailIt's), that B and C get nothing from SOGo, and that A's copy in SOGo's web UI
   is the accepted one.
2. **`SCHEDULE-AGENT=NONE` before a delete keeps the server quiet** (`edit.rs`,
   `without_scheduling`; `delete_whole`). A invites B in WeMailIt, then deletes the
   meeting with "Tell The Attendees" unticked. Check that B gets no cancellation and
   that the item is gone in SOGo. Ticked: B gets one cancellation.
3. **`Schedule-Reply: T` / `F` on DELETE** (`DavRequest::schedule_reply`). B, invited by A
   (a server copy), deletes it in WeMailIt with "Tell The Organizer I Decline": A gets
   one decline from SOGo and none from WeMailIt. Unticked: A gets nothing.
4. **Insignificant changes.** A changes only the title or a reminder of a meeting with B:
   check whether SOGo sends B an update anyway (WeMailIt counts everyone told for any
   change of a meeting, so the sending limits stay on the safe side either way).
5. **The server copy of an invitation.** A invites B; check that SOGo puts the copy in
   B's calendar (WeMailIt then answers it there, `RepliesBy::Server`) and that B's
   answer written there reaches A from SOGo.
6. **The schedule inbox is not read.** WeMailIt never reads the CalDAV schedule inbox or
   outbox (RFC 6638); invitations come only from mail and from the copies SOGo puts in
   the calendar. Check that nothing SOGo keeps only in the schedule inbox is missed.
7. **Authentication-Results.** Check the header rspamd (Mailcow) adds: its authserv-id
   must be the account's IMAP or SMTP host name for `senderVerified` to be true, and it
   must be the topmost one. If Mailcow uses another name, `senderVerified` is always
   false (safe, but every Update and Remove asks for confirmation).
8. **`DAV:owner`** marks calendars shared with A (`shared`, migration 18): share one of
   B's calendars with A and check that WeMailIt neither looks for A's copies in it nor
   answers there.

### Calendar: Moving Events

Moving events to another time (drag, resize, keyboard) and to another calendar (move,
copy, Copy To My Calendar) from `design/mockups/calendar-next.html`, view 7. User docs:
[Calendar](calendar.md#moving-events). Making an event by dragging across empty time
(decision 1 of view 7) is not built.

- **Another time** needs nothing new on the server: the web client reads the editor
  (`GET …/editor`, this day or the series), changes only the time fields
  (`eventDrag.ts`, `retimedFields`: the clock moves in the event's own zone, a floating
  time by its clock, all-day events by dates, a weekly or monthly repeat follows its
  start's day through `repeatFollowingStart`) and saves with `PUT
/mail/calendars/events/{id}` over the revision read, `base` as read: the same
  ETag/If-Match, Changed Elsewhere and meeting rules as the editor. A meeting with
  people whose save `sendsUpdates` asks first; Undo is a second save back over the
  version the first save answered with (a meeting asks again).
- **Another calendar**: `POST /mail/calendars/events/{id}/transfer` with
  `{calendarId, mode: "move" | "copy", revision?}` → `EventTransferView` (`outcome`:
  `moved`, `copied`, `half_done`, `changed`, `gone`, `copy_not_kept`; `eventId` of the
  event in the other calendar, `way` (`server_move` or `copy_then_remove`),
  `withoutPeople`, `transfer` (an `OpenTransferView` when `half_done`), `current`).
  Order as every calendar write: rate limit (`calendar_write`), the path's event and the
  body's calendar checked as the person's (a foreign, missing or malformed id is the
  same `404`), then the body: the same calendar, an unknown mode and a move without
  `revision` are one `422` naming the fields; read-only targets, moving a read-only
  event and a meeting to another account are `422 mail_action_refused`. Audit:
  `mail.calendar_event_moved` (also `half_done`, and `not_known` when the mail server
  could not be reached or did not answer after a write was sent) and
  `mail.calendar_event_copied`, with `{scope, to, toAccount, outcome, way, copy}`, never
  the title. Tests: `tests/calendar_write.rs` (`events_move_and_copy_between_calendars`),
  the id sweeps of `tests/mail.rs` and `tests/mail_security.rs`, `tests/routes.rs`.
- **Open moves**: `GET /mail/calendars/transfers` → `{transfers: OpenTransferView[]}`
  (moves of the person's accounts that ended half done, or were left `running` by an
  earlier run of the program; both calendars are read again for each), and `POST
/mail/calendars/transfers/{transferId}` with `{choice: "check" | "remove_original" |
"keep_both"}` → `TransferResolvedView` (`outcome`: `moved`, `closed`, `open` with the
  `transfer` as read now). `OpenTransferView`: `id`, `account`, `fromCalendarId`,
  `toCalendarId`, `summary`, `why` (`not_removed`, `original_changed`,
  `removal_unanswered`, `not_checked`, `copy_differs`, `copy_unanswered`,
  `move_unanswered`, `interrupted`, and for a split `original_gone`: the original series
  is no longer in the calendar, so it is not a split), `place` (`both`, `target_only`, `source_only`,
  `neither`, `unknown`), `originalEventId`, `eventId`, `canRemove`, `deletedId`,
  `startedAt`. Another person's or a missing id is `404`; a move still running in this
  run of the program is `429 busy`; a bad choice `422`. `remove_original` works only when
  `canRemove` (the copy was compared and the original's etag is the one recorded) and
  deletes with `If-Match` on that etag; a `404`/`410` answer counts as removed. Audit:
  `mail.calendar_event_moved` `finished` when it ends moved.
- **Engine** (`calendar/transfer.rs`, `engine/calendar_transfer.rs`,
  `transfer_calendar_event`, `open_calendar_transfers`, `resolve_calendar_transfer`).
  The way a move goes is chosen in one place, `transfer::move_plan(same_account,
people)`, with `TRY_SERVER_MOVE`. `people` is `transfer::is_meeting` (any `ATTENDEE`,
  or an `ORGANIZER` that is not the account, in any component) or `names_people`; a
  meeting is never copied and removed, and an organizer-only event moved to another
  account loses its `ORGANIZER` (`without_organizer`). Before anything is sent the move
  is recorded (`calendar_transfers`, SQLite migration 25, PostgreSQL step 4:
  `store/calendar_transfer.rs`, kept 30 days; beyond 50 per account the oldest finished
  rows go, never a running or half done one; one open move or split per event: a second
  is refused with `422 mail_action_refused` until the first is settled) with the
  Recently Deleted copy's id. The one-open rule is checked by the store inside its
  write transaction, for an item that an open move or split starts from (in the same
  account) and for one that is the target of an open move (matched by the target's own
  account, `to_account_id`, so a move between accounts counts). Only the first half is
  also held by the database: the unique partial index `calendar_transfers_one_open` on
  `(account_id, from_calendar, from_href)` for rows `running` or `half` (SQLite
  migration 27, PostgreSQL step 6). An insert that meets that index is refused the same
  way, never a database error; any other database error is passed on. Before the index
  is made, a store that already holds two open rows for one item is refused by name
  (the row ids, and to settle them under Half Done with the previous version), with
  nothing changed; the server's import of an old `mail.db` refuses the same way. The
  Recently Deleted copy is hidden from Recently Deleted while the row is
  `running` (`NOT_MOVING` in `store/calendar_write.rs`) and dropped as soon as the move is
  known to have happened. Put Back of a copy whose move arrived in the target answers
  `exists` and drops the copy (`moved_copy_arrived`), so a UID is never in two calendars.
  Within one account the WebDAV `MOVE` (`Destination`, `Overwrite: F`, `If-Match` on
  the stored etag) is tried first; its answer is read by meaning
  (`dav::client::move_outcome`): `201`/`204` moved, `207` by its inner status, `412`
  precondition, `404`/`410` not found, `401`/`403`/a redirect are refusals that say what
  they are, `501`/`502`/`507` and other `4xx` not supported (the fallback), every other
  answer or none is unknown. `412`, `404` and unknown re-read both calendars
  (`engine::calendar_write::reread`: found, missing or unknown) before anything is
  said; the fallback starts only when the event is still in the source and not in the
  target. The fallback copies (`If-None-Match: *`; a `PUT` without an answer re-reads
  the target), reads the copy back and compares it (`transfer::same_copy` over
  `COMPARED`: the times, the rule and its exceptions, the text, status, transparency,
  class, organizer, attendees, the attachment count and the alarms' action and trigger;
  servers may rewrite the rest), then removes the original as an ordinary delete; a
  removal that answers `404`, or one without an answer after which the source no longer
  has it, counts as done. A move that stops answers `half_done` with an
  `OpenTransfer`: why and where the event is as read just now, never an error. The copy
  leaves out client state (`CLIENT_STATE`: `X-MOZ-*` received/snooze, `REQUEST-STATUS`,
  alarm `ACKNOWLEDGED`/`X-MOZ-LASTACK`); the origin note names a calendar shared with
  the account as shared. A taken name for the new copy is refused
  (`NAME_TAKEN`), not `busy`. The fake DAV server answers `MOVE` (`dav/fake.rs`;
  `refuse_move`, canned answers, `after_put`; `TestKit::refuse_moves`). Tests:
  `dav/calendar_transfer_tests.rs` (answers by meaning, refusals, a copy not the same,
  a copy `PUT` without an answer, a removal that happened, a move stopped between its
  steps found at the next start, Put Back never making the event twice, meetings in any
  component).
- **Desktop**: `mail_calendar_event_transfer`, `mail_calendar_transfers` and
  `mail_calendar_transfer_resolve` (`commands/calendar_write.rs`), the server's checks
  and order (a missing `calendarId` is `invalid_body`, as on the server);
  `contract_tests.rs` checks the views against `api/openapi.json`.
- **Web** (`web/src/calendar/`): `eventDrag.ts` (snapping, the drag threshold, keys,
  the occurrence drawn while it moves, the new fields, `seriesDayProblem`: whether a
  change of day can go to the whole series, the tip with the end and length while
  resizing), `eventMoves.ts` (`useEventMoves`: the pointer with page-level listeners
  from the press on (a press let go anywhere ends), press and hold on touch, the
  keyboard mode (M) with its ways out (Escape anywhere, the focus or a click elsewhere
  cancels, the view follows past the days shown through `follow`), the questions, Undo,
  refusals, the open moves read once when the window opens), and `EventMove.tsx` (the
  dialogs: Move A Repeating Event with the reason when only this one can move, Send The
  New Time To N People?, the calendar picker, This Meeting Cannot Move To Another
  Account, Half Done). Move It Anyway applies the same `TimeChange` again over the
  version there now (`retimedFields`), never the fields read before. Agenda has no
  dragging and no M. The grids mark drop targets with `data-drop-day` (with
  `data-drop-kind="time"` on time-grid columns), `data-drop-days` (the all-day row)
  and `data-cal-drop` (the calendar list). `transferEvent`, `openTransfers` and
  `resolveTransfer` are optional in `CalendarMethods`; Move To Calendar… shows only
  when the client has `transferEvent`. The fake mirrors the routes (`refuseMoves`,
  `halfDone`, `failWrites`, `noDeletedCopy`, `changedElsewhere`, open moves). Tests:
  `EventMove.test.tsx` (pointer drag and resize, the threshold, a press let go
  elsewhere, a drop outside, keyboard and its ways out, following past the days shown,
  repeating and meeting questions, the series rules (Monday/Wednesday/Friday, every
  weekday, across a change of the clocks, all-day, monthly), Undo, failures, double
  Enter, read-only and invitation refusals, moving and copying, Half Done and the open
  moves), the contract tests.
- **Needs a real SOGo test**: whether SOGo answers `MOVE` between two calendars of one
  account (WeMailIt falls back to copy, check, remove when it does not), which answer
  SOGo gives when `MOVE` is not supported, and which compared properties SOGo rewrites
  (a copy it rewrites is `copy_differs`, and the original stays).

### Series Split (This One And All After It)

- **Engine, pure** (`calendar/split.rs`, a child of `calendar/edit.rs` so it uses the
  editor's helpers): `split_series(raw, key, occurrence, uid, now, own)` gives the
  original shortened and the new series. The original ends before the occurrence: a
  `COUNT` series gets `COUNT` = the days before it; otherwise `UNTIL` is the day before
  as a `DATE` (all-day), the local time a second before (floating), or the UTC instant a
  second before with `Z` (UTC and zoned: the zone's own offset on that day, so a change
  of the clocks is followed). The new series has a new UID, `DTSTART` = the occurrence
  (its parameters kept), `DTEND` the same length (whole days for all-day), the `COUNT`
  that was left, a new `DTSTAMP`, `SEQUENCE` 0 and new `CREATED`/`LAST-MODIFIED` when
  present. Days changed or left out before the occurrence stay with the original; from
  it on they go to the new series (a `DATE` in a timed series compared by day). The
  change is then made with `edit::apply` on the new series (series scope, so its changed
  and left-out days move with a new start). Refused: an override key, no rule, the first
  day (the engine changes the whole series instead), a time that is not one of its days
  or was left out (`not_an_occurrence`); `RDATE`, `EXRULE`, several `RRULE`s, a rule that
  cannot be read or expanded (`rule_unsupported`); someone else's meeting, a cancelled
  event. `split_fields` keeps the new series' own repeat when the repeat was not changed,
  and its `COUNT`/`UNTIL` when only other parts of the repeat were. Tests:
  `calendar/split_tests.rs` (a zoned series across a change of the clocks, `COUNT`,
  floating, all-day, UTC, the refusals, changed days moving with the new start).
- **Engine** (`engine/calendar_split.rs`, a child of `engine/calendar_transfer.rs`):
  `split_calendar_series(event, occurrence, revision, base, fields, gate)`. The checks
  first (read-only, no version, a stale revision → `Changed`, too large), then a series
  with people invited is refused (`SPLIT_MEETING`: a new series would send them new
  invitations). The first day goes to `update_calendar_event` (the whole series). Then
  `base` must be what the series reads as (else `Changed`), the new series' fields are
  checked, and one database call records the split in `calendar_transfers` (from = to =
  the calendar, `to_href` the new item, `sent` its body, `way` = `split:<occurrence>`, no
  migration) together with a Recently Deleted copy of the series as it was (hidden while
  the split runs; none → `CopyNotKept`, nothing written). The new series is written first
  (`If-None-Match: *`; a name taken is refused; no answer → re-read) and read back and
  compared; only then is the original shortened (`If-Match` the version read; `412` →
  `original_changed`; `404` or missing → `original_gone`; no answer → re-read). It counts
  as done only when the original read back is the shortened body this split sent
  (`Orig::Ours`: `still_holds` false and `transfer::same_copy`; Half Done remakes that
  body from the kept copy, `deleted_event_raw`); an original ended or changed by another
  app reads as still holding (`Both`, the days may show twice), a missing one is
  `original_gone` with no original, which Check Again never calls done and Keep Both
  leaves with its copy under Recently Deleted. The people the new series invites go
  through the `SendGate` as for an update (`people_told(new, fields, 0)`: checked before
  the record, counted once written). `start_transfer` refuses a second running or half
  done move or split of the same item (`TRANSFER_OPEN`). Only a split that ends half done
  stays recorded, with its copy. In the record, "source" means the original still has
  the days from the split on and "target" the new series is there; **Finish The Split**
  (`remove_original`) writes the shortened original over `from_etag`, and a finished
  split answers `TransferResolved::Split` (`moved` on the wire). The new series leaves out
  other programs' state lines and its reminders' `UID`/`X-WR-ALARMUID`
  (`transfer::drop_client_state`); a day changed on its own is not split at, nor a series
  with a `RANGE` override. Tests: `dav/calendar_split_tests.rs` (the fake DAV server's
  `Canned::hang_up` is a real lost answer), `tests/calendar_write.rs`
  (`a_series_is_split_through_the_route`).
- **Server**: `POST /mail/calendars/events/{eventId}/split` (`split_calendar_series`,
  `SplitSeriesRequest` → `SeriesSplitView`: `split`, `half_done` with `transfer`,
  `changed` with `current`, `gone`, `copy_not_kept`); audited as
  `mail.calendar_event_changed` with `scope: split`. `OpenTransferView.splitAt` is the
  occurrence for a split, null for a move.
- **Desktop**: `mail_calendar_event_split` (`commands/calendar_write.rs`).
- **Web**: `splitSeries` (optional in `CalendarMethods`). `eventDrag.ts` has `fromDay`
  (the series' fields from one of its days), `isFirstDay` and `SPLIT_MEETING_TEXT`.
  Moving (`eventMoves.ts`) reads the series and the day and offers **This One And All
  After It** only for a later day, not changed on its own, of a series without people
  (with people: hidden, and the question says why); the series rules for a change of
  day apply to it too. The editor (`CalendarView.tsx`, `RepeatQuestion`) offers it the
  same way and opens the series' editor from that day (`split` on `EventEditor`), whose
  Save splits. Half Done of a split (`SplitHalfDone` in `EventMove.tsx`) says what is
  known and offers **Finish The Split** only when the server says it is safe. The fake
  mirrors the route (`halfDone`, `noDeletedCopy`, `changedElsewhere`, `failWrites`).
  Tests: `EventMove.test.tsx`, `CalendarWrite.test.tsx`, the contract and Tauri tests.
- **Needs a real SOGo test**: that SOGo keeps a series' days changed on their own when
  the original's `UNTIL` is shortened, how it shows a split series to other devices, and
  whether its answers to the new series' `PUT` carry an `ETag`.

### Calendar: Searching Events

Decisions 8 and 9 of `design/mockups/calendar-next.html` (view 3). User docs:
[Calendar](calendar.md#searching-events).

- **Engine** (`calendar/search.rs`, `engine/calendar_search.rs`, owner operation
  `search_calendar_events(EventSearch { text, time_zone, show_declined })` →
  `SearchResults { hits, from, to, now, truncated }`). No new table and no migration:
  `Store::calendar_search_batch` (`store/calendar.rs`) reads one batch of the
  `calendar_events` index rows of the owner's shown calendars (`c.shown = 1`, the
  `visible_clause` of the events query) whose span meets the window: `SEARCH_BATCH`
  (500) rows with `e.id` above the cursor and at most the highest id stored when the
  search began (a keyset cursor, `ORDER BY e.id`), and the words are matched in Rust,
  not in SQL, so SQLite and PostgreSQL find the same rows in the same order. **Each
  batch is its own short `Db::read_within`**: the reader connection is given back
  before the batch is parsed and matched on `spawn_blocking` (code review H-2), so a
  search never holds a reader while it matches. A row changed between two batches may
  be missed or read in either version, never twice (rows stored again under a new id
  after the search began are above the bound). The window is now minus and plus 731 days
  (`SEARCH_BACK_SECONDS`, `SEARCH_AHEAD_SECONDS`), taken from the engine's clock.
  Matching is mail search's rule (`crate::search::search_terms(text, 200, 10)`,
  `tokens`: lower case, Latin accents removed, split at punctuation): every word must be
  held as consecutive tokens within one field or one person (title, place, notes, the
  organizer, each attendee's name and address), the last token of the last word also as
  a prefix. `SearchField` says where (`title`, `place`, `notes`, `people`); when the
  title did not match, `excerpt` is up to 5 words before and 12 after the match in the
  notes ("…" where cut, at most `MAX_EXCERPT_CHARS` 160), or the person as
  `Name <address>`. Declined meetings are left out unless `show_declined`.
- **Where a result shows.** Each matched row is expanded with the events query's
  `occurrences_within` (EXDATE, RDATE and changed days respected): the first occurrence
  not ended at `now` (upcoming), else the latest one since `from`, looked for in 31-day
  steps back for a series (one step for a single event). Rows are grouped by stored item
  (`calendar_events.item_id`: a series and its changed occurrences), keeping one that is
  not cancelled over a cancelled one (a day the organizer called off is never the
  series' "next time" while another is still on), then the soonest upcoming, else the
  latest past; so a series shows once at its next time, and a day changed on its own
  with its own words shows as that day. Order: upcoming soonest first, then past newest
  first, then by event id and key. A series' result carries its `rule` (the
  `RuleSummary` of the details), shown in words ("Repeats Every Week On Tuesday").
- **Bounds.** At most `MAX_SEARCH_ROWS` (20,000) rows or `MAX_SEARCH_BYTES` (64 MiB)
  read (a row that would pass the byte cap is left out, so the cap is never passed;
  the parsed matches kept are at most `MAX_SEARCH_MATCHES` (2,000) and each is smaller
  than the row it came from), `SEARCH_TIME` (5 s) from the moment the first reader is
  held to the last result placed (reading, matching and placing all check it), one
  `Budget::new(RANGE_WORK)` of expansion (off the runtime, `spawn_blocking`), and
  `MAX_SEARCH_RESULTS` (100) upcoming plus 100 past. Anything cut sets `truncated`,
  also with no results: the clients then say the search did not finish, never "no
  events match". The caps are a `SearchCaps` (smaller in the tests). Text over 200
  characters or 10 words is `InvalidInput`.
- **Turns.** A search takes one of the owner's range turns (`RangeTurn`, as an events
  query) and one of the engine's `SEARCHES_ENGINE_WIDE` (2) search turns, fewer than
  its `MAX_READERS` (4) reader connections (a compile-time check), so searches can never
  take every reader. Waiting more than `SEARCH_WAIT` (2 s) for a turn, or
  `SEARCH_READER_WAIT` (2 s) for the first batch's reader, answers `Busy` (try again),
  never an empty result. When the caller goes away (the HTTP request was dropped, or
  the web client aborted it), the future is dropped and the search stops at the next
  batch, giving its turns back.
- **Server**: `POST /mail/calendars/search` (`api/calendar.rs`, `search`, CSRF, the
  calendar rate window) with `{q, timeZone, showDeclined?}` → `EventSearchView`
  (`from`, `to`, `now`, `timeZone`, `results: [{occurrence, upcoming, matched,
excerpt, rule}]`, `truncated`). A `POST` so the words are never in an address or an
  access log line; nothing of them is logged. Registered with `Routes::mail_lookup`: a
  search the panel runs again by itself sends `X-Passive-Request` and does not refresh
  the session's idle time. `422` for `q` missing or blank (`required`), too long
  (`too_long`) and a bad `timeZone`; `400` for unknown fields; `429` "Searching is busy"
  with `retryAfterSeconds` 2 when the engine answers `Busy`.
- **Desktop**: `mail_calendar_search` with `{request: {q, timeZone, showDeclined?}}`,
  the same checks and view (in `COMMANDS`, `build.rs`, `capabilities/default.json`,
  `contract_tests.rs`). It searches this computer's copy, also offline. A command
  cannot be stopped from the web view: `tauri.ts` drops the answer of a search whose
  signal was aborted.
- **Web**: `CalendarMethods.searchEvents(request, { signal, byItself })` (optional;
  `calendarClient` passes it on). The panel aborts a search when a newer one replaces
  it (an `AbortController` per search), sends `byItself` when it searches again without
  the person (a sync ended, a busy answer), and asks a `429` again by itself after the
  stated `retryAfterSeconds` (`ApiError.retryAfterSeconds`; at most 3 times, as the
  week asks a busy range again).
  In Calendar the top bar's box is **Search Events** (`SearchBox` gained `placeholder`,
  `label`, `hint`, `onDown`, `controls`); AppShell holds its text, the query (after
  `SEARCH_DEBOUNCE_MS`, or Enter), whether it is open and Down's counter
  (`EventSearchControl`, `eventSearchModel.ts`), and takes **Ctrl+E** and **/** (not
  while typing) in Calendar. `EventSearch.tsx` is the panel over the week (the whole
  screen on a phone, with `PhoneSearchBar` and its own id): a listbox with Upcoming and
  Past groups, roving focus (arrows, Home, End, Enter, Up from the first back to the box,
  Escape closes the search, not the event opened from it), `<mark>` from mail's
  `highlight`, a visually hidden "Found in the …" per result, the footer naming hidden
  calendars with **Search It Too** (it shows them through the existing set-shown call,
  which starts a sync; until that sync ends the footer says "Family is now shown and
  syncing; the results update when it is done", and the search runs again only once it
  ended, `CalendarView`'s `searchShown`), the skeleton (a status with the text
  "Searching…"), None Found with the range and the number of calendars, **Search Did
  Not Finish** with Try Again when `truncated` came with no results, the "Not everything
  could be searched" note (and the same words in the status line) when it came with
  some, the failure with Try Again, "Search Needs A Connection" on the web offline, and
  on the desktop offline "Offline: searched the events stored on this computer (synced
  HH:MM)". Result rows say **Cancelled** and **Declined** in words (struck through as in
  the grid) and the repeat in words (`ruleText`). Down pressed before the results came
  does nothing later. Ctrl+K in Calendar goes to Search Events on a phone too; closing
  the phone's search screen gives the focus back to its Search Events button. The same
  words searched again keep the results shown until the new answer. Choosing a result
  sets the calendar's day and opens the occurrence by its key (the reminder's
  `pendingShow` path). The fake answers like the server (`failSearch`, `searchCap` for
  tests; the same order, excerpt and rule). Tests: `dav/calendar_search_tests.rs` (each
  cap and `truncated`, other reads going on while a search waits between batches, a
  dropped search giving its turns back, a cancelled day, all-day events in three
  zones) and the unit tests in `calendar/search.rs` (engine; on PostgreSQL with
  `WEMAILIT_TEST_ENGINE_PG=1` and `--features postgres`), `tests/calendar.rs`
  (`events_are_searched_in_the_shown_calendars_only_for_their_owner`), the desktop
  contract tests, `EventSearch.test.tsx` (a stale answer, the cut states, busy retries,
  Cancelled and Declined) and the web contract test.
- **Not found:** people invited after the first `MAX_ATTENDEES` (100) of a meeting are
  not kept in the index's details, so they are not searched.

### Calendar: Subscribed Calendars And Calendar Files

"Subscribe And Import" (`design/mockups/calendar-next.html`, view 5, decisions 12 to 15):
a calendar read from an `https` address and kept by WeMailIt only, and an `.ics` file
imported into one of the person's calendars. Export As Calendar File
(`calendar-export-save-all.html`) is described with the server's routes below.

- **Fetching** (`crates/wemailit-core/src/calendar_feed.rs`, `FeedFetcher` in
  `Inner.feeds`): the server fetches for the web client, the desktop app for itself; the
  mail server never does. `https` only (`webcal://` and `webcals://` are read as
  `https://`), port 443 only, no user name or password in the address. The host is looked
  up once and refused when any address is not public unicast (`net::classify`: loopback,
  private, link-local, shared, multicast, documentation and other reserved ranges, cloud
  metadata addresses, IPv6 forms embedding such an IPv4 address), and on the server also
  the operator's deny list shared with Load Images (`WEMAILIT_IMAGES_DENY`); every
  redirect (at most 3, never to `http`) is checked again. The engine connects to the
  address it checked and verifies the peer is that address (no second lookup). At most
  5 MB, counted as the body streams in, and 20 seconds for the whole read; at most 2,000
  events; `ETag` and `Last-Modified` are sent back for a conditional read; no cookie,
  `Referer` or `Authorization`. Failures are logged with the host only. An address
  written as numbers that is not public is `private_address`; a name that resolves to
  one is `unreachable`, the answer of a site that is not there (no oracle for names
  inside the server's network). One read per person at a time and 8 fetches
  engine-wide (`busy`); a fetch slot is given back before the body is parsed, and
  parsing (subscriptions and imports) takes one of `READS_AT_ONCE` (2) engine-wide turns,
  waiting at most `READ_WAIT` (10 s), else `busy`; one person holds at most one of them
  (`read_turns`), and the indexing of a refreshed feed (`mirror`) has its own
  `READ_TIME_LIMIT`. Reads a person starts (subscribe,
  refused attempts included, and Refresh Now) count against `PERSON_FETCHES` (10) per
  `PERSON_FETCH_WINDOW` (10 minutes), and Refresh Now of one subscription waits
  `MANUAL_REFRESH_GAP_SECS` (60) from its last attempt; both are checked before anything
  is fetched and answer `busy` (`engine/calendar_subscribe.rs`, `FeedLimits`; tests set
  them with `TestHooks::with_feed_budget`). The background pass does not count. Tests:
  `calendar_feed_tests.rs` (each refusal, also after a redirect and after resolution,
  with a fake https site on loopback allowed by the test hook
  `allow_feed_loopback_port`).
- **Reading** (`calendar/file.rs`, `calendar/subscribe.rs`): fetched and imported data
  is untrusted. `split` cuts a file into one item per `UID` (its `VEVENT`s and the
  `VTIMEZONE`s they name), each read exactly like an item synced from a calendar server
  (the same index, the same caps), with the limits checked before the work (5 MB, 2,000
  events, 400,000 lines, nesting); `VTODO`, `VJOURNAL`, `VFREEBUSY` and unknown
  components are left out. An event without a `UID` (or with one over 255 bytes) gets one
  made from a digest of its own lines without `DTSTAMP`, `LAST-MODIFIED`, `SEQUENCE` and
  `CREATED`, so reading the same file again, or a feed that restamps its events, gives
  the same identity. Memory is bounded before the work grows: at most
  `MAX_FILE_ZONES` (100) `VTIMEZONE`s of at most `MAX_ZONE_BYTES` (64 KiB) are kept per
  file (looked up in a set, never scanned per name), at most `MAX_ITEM_ZONES` (50) per
  event, an item stops at `MAX_ITEM_BYTES`, and all items of one file together at
  `MAX_TOTAL_ITEM_BYTES` (4 × 5 MB, else `too_large`); the whole read stops at
  `READ_TIME_LIMIT` (10 s, `too_complex`, checked every 1,024 lines and per item). A lone
  `\r` is a line break for every reader, and other control characters (and U+2028/2029)
  in a value become a space. A calendar with no events is a calendar (a subscription may
  start empty); an import refuses it (`no_events`). The web client shows every text as
  plain text.
- **Store**: a subscription is a `dav_collections` row with `subscribed` 1 (0: the mail
  server's calendars; 2: removed, kept 30 days) and the href
  `wemailit-subscription:<uid>`, and its address and read state in
  `calendar_subscriptions` (SQLite migration 28; PostgreSQL migration 7, both appended
  after the one-open-transfer index; `subscribed` is checked `IN (0, 1, 2)` on both). The
  address can hold a private key, so it is stored sealed (`v1.` + base64 of nonce and
  AES-256-GCM ciphertext, the account id in the associated data) under a per-account key
  in the `SecretStore` (`SecretKind::CalendarFeedKey`, beside the mail passwords: the
  sealed `mail_secrets` table on the server, Windows Credential Manager on the desktop);
  `feed_host` keeps the host shown. A development database made by the build at
  `0a36574` holds the addresses in plain text: discard it, never migrate it (the
  migration was changed in place before release). A lost key (the server wipes an account's secrets
  when its person is blocked or its mail server changes; a failed password check wipes
  the passwords only) gives `address_lost`. The DAV sync, writes and moves skip
  subscribed rows; read-only always. A refresh replaces the events (the site's removals
  included); an empty answer after events were read is refused (`emptied`) and keeps
  them. Removed subscriptions are forgotten after `REMOVED_KEEP_SECS` (30 days) only by
  the background pass, per owner (`Store::forget_expired_removed_subscriptions`, called
  from `refresh_due_subscriptions`), never by a read; lists and the 20-per-account count
  leave out expired ones. Every change takes the owner, also inside the store. Moving
  an account to another host keeps its subscriptions. Put Back keeps when the
  subscription is next due (the wait after a failure included), so Remove then Put Back
  never makes it read sooner.
- **Refresh**: daily by default, every 6 hours at most often, or weekly. The server
  refreshes due subscriptions after an account's background mail, contacts and calendar
  pass (`background.rs`, the same slot), so only when background sync is on; the desktop
  app after its calendar sync (`commands/mail.rs`).
- **Back-off** (`engine/calendar_subscribe.rs`, `retry_wait`): a failed refresh waits
  `RETRY_FIRST_SECS` (6 h, the shortest refresh, so a failing site is never asked more
  often than a working one), doubled for each failure in a row (`calendar_subscriptions.
failures`) up to `RETRY_MAX_SECS` (a week), plus up to `RETRY_JITTER_PERCENT` (10 %)
  at random. A clean read or a `304` resets it. A `429` or `503` is `refused` to the
  person; its `Retry-After` (seconds or an HTTP date in any of its three forms, at most
  `RETRY_AFTER_MAX`, a week) is a floor for the wait and is stored as `not_before`,
  which Refresh Now honours too (it answers the stored problem and asks nothing); without
  one, `not_before` is `SITE_HOLD_DEFAULT` (5 minutes) on, so Refresh Now cannot ask the
  site again and again. Any error of a refresh (a fault caught while reading included) is
  recorded as a failure (`not_calendar`), so it backs off too. "No room to keep every
  event" (`too_large_to_keep` from the store caps) is a read that worked: recorded as
  `Fetched` with a note (new validators, `failures` 0, due after its refresh, the note
  shown as the problem; a `304` keeps the note). Subscribe indexes the answer before it
  makes the subscription, and undoes a new one whose events could not be stored
  (`Store::undo_new_subscription`, only a row never read), so no empty subscription is
  left behind. Conditional requests: the stored
  `ETag` / `Last-Modified` go out as `If-None-Match` / `If-Modified-Since`, to the first
  host only (never to another host a redirect leads to). A fetch that came back but found
  no free read is recorded as `Deferred` (due again in `READ_BUSY_WAIT_SECS`, 15
  minutes; not a failure), so it is not fetched again at every pass. SQLite migration 29
  and PostgreSQL migration 8 add `failures` and `not_before` (also in `import_desc.rs`).
- **Budget per site** (`calendar_feed.rs`, `SiteBudget`, one per engine: one per server
  process, one per desktop app): every request, each redirect hop too, is counted
  against its host name (without a trailing dot) and the first `ADDRESSES_TRIED` (4)
  addresses it resolved to (the ones connected to, in canonical form, so an IPv4-mapped
  IPv6 address is its IPv4 one), all or nothing, without waiting. The host is checked
  before the lookup but counted only after it, together with the addresses, so a lookup
  that fails or is refused spends nothing. Host: `HOST_FETCHES_AT_ONCE` (2) and
  `HOST_FETCHES_PER_WINDOW` (120 in `SITE_WINDOW`, 10 minutes: one every 5 s on average,
  enough for about 4,300 six-hourly or 17,000 daily subscriptions on one host).
  Address: `ADDRESS_FETCHES_AT_ONCE` (4) and `ADDRESS_FETCHES_PER_WINDOW` (240), looser
  because one address can carry many sites. Fairness: one person takes at most
  `PERSON_SITE_SHARE` (12) of a site's window. A `429`/`503` holds the host for that
  person for its `Retry-After` within `SITE_HOLD_MIN`..`SITE_HOLD_MAX` (1 to 15 minutes;
  `SITE_HOLD_DEFAULT`, 5, without one), and for everyone once it answered so to
  `THROTTLED_PEOPLE_FOR_ALL` (2) different people in the window; one person's answers
  alone, however many, never hold it for others (it stays held in full for that person).
  At most `SITES_TRACKED` (4,096) sites are kept; past that the one used least recently
  that is neither running nor held is forgotten (its count starts over), found from a
  queue by last use, never by a scan of the table under its lock (up to 64 live sites are
  looked at; stale queue entries are dropped without counting, so a long-running server
  with a full table does not refuse new sites for nothing); one person adds at most
  `PERSON_NEW_SITES` (64) new sites in a window, so nobody can fill the table. Over
  budget is `busy` to the person, never a failure: it is recorded as `Postponed`, due
  again within 5 to 15 minutes at random (`SITE_BUSY_WAIT_*`, never later than it was
  due), without touching `failures` or the last try, so the background pass reaches the
  person's other sites next time; the engine's own limits (the person's turn, the fetch
  slots, the reads) still end the pass. A subscription postponed while its last good
  read (or, never read, its making) is more than `POSTPONED_SILENT_PERIODS` (3) of its
  own refresh periods old shows `busy` as its problem ("Many calendars are being read
  at once; try again in a moment.", the existing text), still not counted as a failure,
  and the next good read clears it. Three periods: one or two missed reads are a busy
  hour on a shared host and not worth a note; three in a row mean the events are
  older than the person chose to allow (18 hours for the most frequent refresh, 3 days
  daily, 3 weeks weekly), so it is no longer silent. A problem already shown (a real
  failure) is kept. Eviction starting a site's window count over is a known limit: to
  evict a site it must be the least recently used of 4,096, which one person adding 64 a
  window cannot target; holds and running requests are never evicted.
- **Local faults in a refresh**: a fault while reading or indexing the answer is caught
  where it happens (`catch_unwind` around `file::split` and the indexing) and shown as
  `not_calendar`, since the answer caused it. Any other error that ends a refresh is
  WeMailIt's own (the store busy, an internal error): it is recorded as a failure with
  the `busy` status, so the subscription backs off as after any failure, and the
  calendar is not blamed. No new wording was needed.
- **No refresh beside Subscribe**: a new subscription is made due one refresh period
  from its making, not at once, so the background pass never picks it while Subscribe
  is still storing (or undoing) the first read; Subscribe records that read itself.
  Refresh Now on a row never read yet (no last try) answers `busy` without fetching, for
  the same reason (its id can be seen in the list a moment before Subscribe returns). A
  row left behind by an undo that failed is read by the background pass one period on.
- **`X-WR-TIMEZONE`**: `file::split` keeps the calendar's own zone when `known_zone`
  accepts it (a plain IANA name the zone database has), written as the database writes
  it. `index_feed` then rewrites each item with `edit::with_calendar_zone`: in each
  top-level `VEVENT` whose own `DTSTART` is a floating date-time (no `TZID`, no `Z`, no
  other `VALUE`), that `DTSTART` and the floating `DTEND`, `EXDATE` and `RDATE` get
  `TZID=<zone>`; a floating `RECURRENCE-ID` gets it only when the series' start (the
  event without `RECURRENCE-ID`, or the override's own when the item has none) was
  floating. Next to a zoned start, floating values are read in the start's zone and stay
  so. The item gets that zone's `VTIMEZONE` (as a new event does); dates, UTC and zoned
  times and every other line are kept. A floating `UNTIL` next to a start that gets a
  zone stays floating: WeMailIt reads it in the start's frame, but RFC 5545 wants UTC
  there (a known limit; Copy To another server has not minded). An item with a floating
  time outside 1900..2200 is kept as written (`vtimezone` never builds a date past 9999
  either), and an item that would pass `MAX_ITEM_BYTES`, or the items together past
  `MAX_TOTAL_ITEM_BYTES`, too. Imported files are not changed (their events are written
  to the mail server as they are).
- **Import** (`engine/calendar_import.rs`): reading a file stores nothing on the mail
  server and returns a token (128 random bits) kept in memory for 30 minutes, at most 2
  per person and 32 engine-wide. The preview says per event `new`, `already_there` (the
  same `UID` in the chosen calendar) or `unreadable`. Pending files also stop at
  `MAX_PENDING_BYTES` (64 MiB) engine-wide. Events are added at most 50 per request with
  `copy_as_own` (no `ORGANIZER`, `ATTENDEE` or `METHOD`, so nobody is sent anything),
  then checked by `file::safe_to_send` (strict CRLF, no other control character; read
  after unfolding, every name plain, so a grouped `X.ATTENDEE` is refused, and no
  `ORGANIZER`, `ATTENDEE` or `METHOD`; one `VCALENDAR` of `VEVENT`s and `VTIMEZONE`s,
  only `VALARM` in an event and `STANDARD`/`DAYLIGHT` in a zone, so no event hides in
  another component; else `unreadable`), and written to
  `wemailit-import-<SHA-256 of the UID>.ics` with `If-None-Match: *`: a `412` means it is
  already there (`already_there`), so a retry after a lost answer never adds it twice.
  The batch stops at the first transport or server error (`failed`, with `problem`); the
  rest are `not_tried`. A token of another person, unknown, expired or forgotten is
  `404`, the same as a missing one. Imported events delete as any event, to Recently
  Deleted. When pending files pass the engine's cap, the oldest file of the person
  keeping the most bytes goes first, so one person's large files push out their own.
  Copy To (`engine/calendar_transfer.rs`, `copy_event`) runs the same
  `file::safe_to_send` on every copy, so an event of a subscribed calendar never reaches
  the mail server with people in it (refused: "This event has lines WeMailIt cannot copy
  safely").
- **Server routes** (`api/calendar_subscribe.rs`; calendar write window, 60 a minute,
  except the list of removed subscriptions, a calendar read, passive when asked):

  | Route                                              | Answer                                                                                                                                                                                            |
  | -------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
  | `POST /mail/accounts/{id}/calendars/subscriptions` | `{address, name?, refresh?}` → `SubscribeView` (`subscribed` or `refused` with `problem` and a fixed `message`; nothing kept)                                                                     |
  | `POST /mail/calendars/{id}/subscription/refresh`   | `RefreshView` (a failure keeps the events read before)                                                                                                                                            |
  | `PUT /mail/calendars/{id}/subscription`            | `{name?, refresh?}` → `CalendarView`                                                                                                                                                              |
  | `DELETE /mail/calendars/{id}/subscription`         | `204` (kept 30 days)                                                                                                                                                                              |
  | `POST /mail/calendars/{id}/subscription/restore`   | `CalendarView`                                                                                                                                                                                    |
  | `GET /mail/calendars/subscriptions/removed`        | `RemovedSubscriptionsView`                                                                                                                                                                        |
  | `POST /mail/calendars/{id}/import`                 | the file as `text/calendar` (at most 5 MB, else `413`; another type `415`), its name in `X-File-Name` (percent-encoded UTF-8; never in the address, which access logs keep) → `ImportPreviewView` |
  | `POST /mail/calendars/imports/{token}/preview`     | `{calendarId}` → `ImportPreviewView`                                                                                                                                                              |
  | `POST /mail/calendars/imports/{token}/events`      | `{calendarId, uids}` (1 to 50) → `ImportAddedView`                                                                                                                                                |
  | `DELETE /mail/calendars/imports/{token}`           | `204` (`404` when not kept)                                                                                                                                                                       |

  A calendar view carries `subscription` (`SubscriptionView`: the host only, never the
  address; how often; when last read; since when failing and why). Audit:
  `mail.calendar_subscribed`, `mail.calendar_subscription_changed`,
  `mail.calendar_subscription_removed`, `mail.calendar_subscription_restored` and
  `mail.calendar_events_imported` (with the count) with the person, account and calendar,
  and `mail.calendar_subscription_refused` (with the `problem` only), never the address,
  the name, the file name or event content. Tests: `tests/calendar_subscribe.rs` (every
  address refusal and its audit, a subscription read from a local https site
  (`common/feed_site.rs`) refreshed, renamed, removed and put back, another person's 404
  on all four subscription routes, files refused by type, size and content, tokens kept
  per person, import without people and never twice), and every route is in
  `tests/routes.rs`, `tests/mail.rs` (the subscription routes name the other person's
  real subscription) and `tests/mail_security.rs`. The engine's
  `dav/calendar_subscribe_tests.rs` and `owner_tests.rs` try another owner against a
  real subscription too.

  Export As Calendar File (`api/calendar_export.rs`, calendar-export-save-all.html):

  | Route                              | Body → answer                                                                                                                                                                                                                      |
  | ---------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
  | `POST /mail/calendars/{id}/export` | `{}` (every event) or `{from, to, timeZone}` (days `YYYY-MM-DD` in that zone, at most 10 years with the last day included; all three or none) → `CalendarExportView` `{fileName, ics, count, skipped}` (`count` 0: an empty `ics`) |

  Counted towards `mail_calendar_write`, then the calendar is looked up (another
  person's, a hidden or a missing one: `404`), then the body is read (at most 8 KiB) and
  the dates checked (`calendar::export::export_dates_problem`), then it counts as a
  download (`mail_download` and a download slot, held until the answer is sent,
  `Connection: close`, `Cache-Control: no-store`). A subscribed calendar is
  `422 mail_action_refused`; over 16 MB (`calendar::export::MAX_EXPORT_BYTES`), or over
  32 MB once escaped in the JSON answer (`MAX_EXPORT_JSON_BYTES`),
  `413 payload_too_large`; bad dates `422 validation_failed` on `from`, `to` or
  `timeZone`; no export turn within 2 seconds `429 mail_busy`. The engine
  (`calendar/export.rs`, `engine/calendar_export.rs`, `store/calendar_export.rs`) reads
  only the stored copy, never the mail server and never `calendar_deleted`:
  - One export at a time in the engine (`EXPORTS_ENGINE_WIDE`; a compile-time assert
    keeps it and the searches' turns below the 4 reader connections).
  - The stored items are read 8 at a time by id (`EXPORT_PAGE_ITEMS`, each item at most
    2 MB) and the index rows 64 at a time, so memory stays bounded on PostgreSQL too,
    whose cursor would otherwise fetch 256 rows at once.
  - One `VCALENDAR`: each `VEVENT` as stored, `X-WEMAILIT-` lines left out, lone CR and
    LF written as CRLF. Only `VALARM` may be inside a `VEVENT` and only
    `STANDARD`/`DAYLIGHT` inside a `VTIMEZONE`; an item with anything else there, or a
    `VCALENDAR` inside its calendar, is skipped and counted.
  - Each `VTIMEZONE` once. A different definition under a name already written is
    renamed `Name (2)` within its own item (its `TZID` line and every `TZID=` parameter
    of that item), so times never shift; the count renamed is logged.
  - With dates it keeps the items with an occurrence in the window (expanded from the
    index), and also those whose index row cannot be read, series past what the index
    keeps (`rule_unsupported`) that start before the last day, and items with no index
    row.

  Audit: `mail.calendar_exported` with the calendar, the counts and whether dates were
  chosen, never a name. Tests: the engine's `calendar/export_tests.rs` and
  `dav/calendar_export_tests.rs` (pages, busy turns, the zone renaming, nested
  components), `tests/calendar_export.rs` (also over 16 MB, a hidden calendar), and the
  route is in `tests/routes.rs`, `tests/mail.rs` and `tests/mail_security.rs` (another
  person's 404, a subscription refused, the body and rate limits). No migration.

- **Desktop commands** (`commands/calendar_subscribe.rs`, table above): the server's
  shapes and order; the file is sent as text in the arguments; `contract_tests.rs`
  checks them against `api/openapi.json` (a `text` argument is the `text/calendar` body).
- **Web** (`web/src/calendar/CalendarFeeds.tsx`, `feedWords.ts`): Subscribe To A
  Calendar from the pane's **+** (`MoreMenu` with a plus), the link mark, **…** on a
  calendar (Refresh Now, Change Subscription…, Remove Subscription… for a subscribed one;
  Import From File… for one of yours), the failing-refresh toast with Try Now (once per
  failure in a window), Removed Subscriptions under Recently Deleted, the Import dialog
  (Add To, New and Already In tags, a box per event, batches of 50), a dropped `.ics` file,
  and full-screen sheets on a phone. The fake (`fakeCalendar.ts`, `fakeCalendarFiles.ts`)
  never fetches: an address passing the checks "answers" with three fictional holidays,
  a host with "unreachable" in it does not answer, `feedFails` makes refreshes fail and
  `importFailsAfter` stops an import batch. Subscribe stays off after a refusal only
  for the address's own problems (`not_https`, `private_address`, `not_allowed`,
  `not_found`); the refusal is an alert and the focus goes back to the address. A
  stopped import keeps the dialog open with what was added and why, and Import tries
  the rest; an older preview answer is dropped and Import waits for the newest.
  Tests: `CalendarFeeds.test.tsx` and the contract test.
- **Not tried against a real SOGo server**: subscriptions never reach SOGo; imported
  events were written only to the SOGo-shaped fake. Check on a real SOGo that an
  imported event (from a file with lone carriage returns, or a person hidden behind one)
  is taken as the person's own and sends nobody an invitation, and that SOGo sends no
  invitation for an imported event or for one copied (Copy To) from a subscribed
  calendar.
- **Known limits**: the budget per site is per engine; two WeMailIt servers (or many
  desktop apps) each have their own. The site budget is kept in memory, so a restart
  starts it over (the back-off and `not_before` are stored and survive). `not_before`
  and `failures` belong to the subscription: removing it and subscribing to the same
  address again asks the site at once (bounded by the in-memory hold, the person's 10
  fetches in 10 minutes and 20 subscriptions an account). `busy` can tell a person that
  someone on this server uses a host (its window is used up or it is held for
  everyone), never who or which address, and each try costs one of their fetches.
  Existing subscriptions get their calendar's zone when the feed changes next (a `304`
  keeps the stored items). Tests: `calendar_feed_tests.rs` (host, address and
  per-person budgets, trailing dots and IPv4-mapped addresses, a full table forgetting
  idle sites, holds per person then for everyone, all three `Retry-After` date forms,
  validators to the first host only), `calendar/file_tests.rs` (zoned series keep their
  exceptions, moved occurrences, far years) and `dav/calendar_subscribe_tests.rs`
  (back-off and reset, `Retry-After` honoured by the pass and Refresh Now, a hold
  without `Retry-After`, an over-budget site postponed and the pass reaching other
  sites, no room for every event, a year near 9999, `X-WR-TIMEZONE`), all against fake
  sites on 127.0.0.1.

### Calendar: Scheduling Assistant

Decisions 10 and 11 of `design/mockups/calendar-next.html` (view 4). User docs:
[Calendar](calendar.md#scheduling-assistant).

- **Engine** (`calendar/freebusy.rs`, `dav/freebusy.rs`, `engine/calendar_freebusy.rs`,
  owner operation `calendar_free_busy(FreeBusyQuery { calendar, people, from, to })` →
  `FreeBusy { outcome, from, to, people }`). No table, no migration: nothing is stored.
  RFC 6638 free/busy: `PROPFIND` of `current-user-principal` (well-known path, then
  `/SOGo/dav/`), `PROPFIND` of the principal's `C:schedule-outbox-URL` (resolved on the
  mail host only), then a `POST` of a `VFREEBUSY` `METHOD:REQUEST` (`ORGANIZER` the
  account, one `ATTENDEE` per address asked, `DTSTART`/`DTEND` UTC) with
  `Content-Type: text/calendar`. The `C:schedule-response` is read per
  `C:response`: the recipient, a `request-status` starting `2.` and the
  `calendar-data`, of which **only `FREEBUSY` lines inside `VFREEBUSY`** are read
  (`FBTYPE` `BUSY`, `BUSY-TENTATIVE`, `BUSY-UNAVAILABLE`; `FREE` dropped; periods as
  start/end or start/duration in UTC; clipped to the range, at most `MAX_BUSY_PERIODS`
  (1,000) per person then `truncated`, `MAX_ANSWER_PERIODS` (20,000) in all; a person
  the answer budget cut off before any busy time was read is `not_known`, never free;
  the answer is read up to `MAX_ANSWER_BYTES`, sized for the budget). No other
  property reaches `BusyPeriod { start, end, kind }`, so a server that sends titles or
  places cannot leak them (tested with a hostile answer). Recipients not asked are
  ignored.
- **Who is asked.** Only through the calendar's own account (`Scope::writable_cal`: a
  foreign or missing calendar is `NotFound` before anything is read or asked), only of
  its mail host (the DAV session's connect policy), and only about the account itself
  and the people whose address has the account's domain (`on_own_server`). Everyone
  else is `outside` and never named to any server. The own address is left out of
  `people` and always comes first. `check_query`: at most `MAX_FREE_BUSY_PEOPLE` (30,
  well below the 100 attendees of a meeting, so a question cannot try many addresses
  of the domain at once), every entry an address (`attendee_address_ok`, letters beyond
  ASCII allowed: addresses are compared without cutting inside a letter), `to` after
  `from`, both within 1970..9999 and at most `MAX_FREE_BUSY_SECONDS` (14 days) apart;
  duplicates (case aside) dropped. An account with no address is `NotFound`.
- **Outcomes.** `answered`; `not_offered` (no `schedule-outbox-URL`, the `POST`
  answered 403, 404, 405, 415 or 501, redirected, not a schedule response, or reading
  it failed); `sign_in_refused` (401 anywhere, or 401/403 to either `PROPFIND`, as
  discovery has it); `unavailable` (not reached, a 5xx, or over `FREE_BUSY_TIME`,
  20 s). Nothing is written, so the DAV claim of a running sync is not taken; it runs
  under the account's shared access and stops when the caller goes away. Only the
  account id and the outcome are logged (debug).
- **Server**: `POST /mail/calendars/{calendarId}/free-busy` (`api/calendar_freebusy.rs`,
  CSRF, `Routes::mail`) with `{people, from, to}` → `FreeBusyView` (`outcome`, `from`,
  `to`, `people: [{address, you, state, busy: [{start, end, kind}], truncated}]`).
  Counted first (`mail_calendar_free_busy`, 30 a minute), then the calendar id (`404`),
  then the body: `400` unknown fields, `415` not JSON, `422` `people`
  (`required`, `too_many`, `invalid_address`), `from` (`required`), `to` (`required`,
  `invalid`, `too_long`). Entries in `tests/mail.rs` and `tests/mail_security.rs`;
  `tests/calendar_freebusy.rs` checks that hostile titles, places and notes never reach
  the JSON, that outside people are never posted, the codes, another person's calendar
  and the rate window.
- **Desktop**: `mail_calendar_free_busy` (`commands/calendar_freebusy.rs`) with
  `{calendarId, request: {people, from, to}}`, the same order and checks, its own
  `calendar_free_busy` window (30 a minute); answers the server's view, built field by
  field (an exact-keys test). In `COMMANDS`, `build.rs`,
  `capabilities/default.json` and `contract_tests.rs`.
- **Web**: `CalendarMethods.freeBusy(calendarId, request, { signal })` (optional; the
  writer passes it on). `http.ts` rebuilds the answer from the contract's fields only.
  `SchedulingAssistant.tsx` (with `schedulingModel.ts` and `schedulingAssistant.css`)
  is the editor's second view (`CalendarWrite.tsx` shows the **Details / Scheduling
  Assistant** switch, group "Editor Page", for a timed event when the client has
  `freeBusy`; the Details fields are the `details` constant, so the form body is
  `showAssistant ? <SchedulingAssistant/> : details`). It asks for the meeting's whole
  day in the viewer's zone, 300 ms after the day or the people last changed (the older
  question aborted, so quick Next Day presses ask once), only about valid addresses
  (`isAttendeeAddress`; a mistyped one is its own "Not an email address" row) and at
  most the first `MAX_FREE_BUSY_PEOPLE` (30). An existing event's stored time (when not
  free) is passed as `stored` and taken out of every known row (`withoutMeeting`)
  before suggestions, clashes, the phone's states and the bars; `clashes` skips you; a
  `truncated` row is not counted. Moves snap to the viewer's quarter hours
  (`stepQuarter`, `roundQuarter`) and are clamped into 08:00–19:00 (`clampStart`; the
  slider is always rendered, pinned at the edge for a meeting outside); Home/End and
  PageUp/PageDown work. With `locked` (the editor's `timeLocked`) the slider is
  `aria-readonly` with no handlers, and no suggestions or Next Day show. `not_offered`
  and `sign_in_refused` show the callout only. Save problems switch back to Details and
  focus the first invalid field. The fake (`fakeFreeBusy.ts`, `fake.calendar.freeBusy`)
  answers like the server (`setBusy`, `outcome`, `fail`, `asked`; your own busy times
  from your events, all-day ones included). Tests: `schedulingModel.test.ts` (with the
  days the clocks change), `SchedulingAssistant.test.tsx`, the web contract and Tauri
  tests.

#### Scheduling Assistant: Real SOGo Checks

Built to the standard (RFC 6638) and tested only against the fake DAV server. To confirm
on a real Mailcow before relying on it:

1. The principal (`/SOGo/dav/<user>/`) answers `C:schedule-outbox-URL` to `PROPFIND`,
   and where it points.
2. A `POST` of `VFREEBUSY` `METHOD:REQUEST` to the outbox is answered with a
   `C:schedule-response` for other users of the same server (or whether SOGo only
   answers its own URL, `/SOGo/dav/<user>/freebusy.ifb`, which WeMailIt does not ask:
   then everything shows `not_offered`).
3. The `request-status` for an address SOGo does not know (`3.7` expected), and for
   people who hide their busy times.
4. The `FBTYPE` values sent (tentative and out-of-office events), and that periods are
   in UTC.
5. Whether the `calendar-data` carries anything beyond `FREEBUSY` (it is dropped either
   way).
6. What a `403` means (no right to see someone's busy times: shown as `not_offered`).
7. Several domains on one Mailcow: people of another domain show `outside` though the
   same server could answer for them.

## API Contract

The OpenAPI document is generated from the server code with `utoipa` and committed as
`api/openapi.json`. After changing the API, regenerate it:

```sh
scripts/gen-openapi.sh
```

On Windows, run it from Git Bash. `cargo test` fails while the committed file is out of
date, and `pnpm test` in `web/` fails while the web client does not match it (see
[Trying Setup And Sign-In Without A Server](#trying-setup-and-sign-in-without-a-server)).
The running server also serves it at `/api/v1/openapi.json`.

The Filters routes, `GET` and `PUT /mail/accounts/{accountId}/filters` and `POST
/mail/accounts/{accountId}/filters/apply`, are in the contract with their outcomes
(`FiltersView`, `FiltersSaveResult`, `FilterApplyResult`); the web client's `http.ts`,
`fake.ts` and `tauri.ts` and the desktop commands `mail_filters`, `mail_save_filters`
and `mail_apply_filter` follow it (see **Routes** under
[Mail Filters](#mail-filters-sieve-and-managesieve)).

`GET /mail/messages/{messageId}/html` is in the contract but is not called by
`http.ts`: the client only builds its address (`MailClient.htmlUrl`) for the frame's
`src`. The fake API has no frame documents, so its `htmlUrl` is `null` (the reading
pane then shows the text) unless created with `htmlFrames: true` (tests).

## Container Image

```sh
docker build -t wemailit-web .
docker run --rm -p 127.0.0.1:8080:8080 -v wemailit-data:/var/lib/wemailit wemailit-web
```

The image is multi-stage: Node builds the UI, Rust builds the server, and a slim Debian
runtime runs it as a non-root user. The data directory `/var/lib/wemailit` is a volume
owned by that user.
