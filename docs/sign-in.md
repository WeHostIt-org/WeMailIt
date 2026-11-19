# Sign-In

This page covers how people sign in to the WeMailIt web server, how the
administrator gets back in when something breaks, and where the server keeps its data.
For the first start, see [First Time Setup](first-time-setup.md); for what people see on
the sign-in page, see [Signing In](signing-in.md).

> **What works today.** Local accounts with passwords, sessions, the sign-in page, the
> recovery sign-in page and the administrator settings API. There are no settings pages
> in the web UI yet, and signing in does not give access to mail yet (the mail window
> shows sample mail). Mailbox Login and Single Sign-On can be configured but **do not
> work yet**; see [Not Available Yet](#not-available-yet).

## Sign-In Methods

An administrator chooses the methods during setup and can change them later. At least
one method must stay on.

| Method | What it means | Status |
|---|---|---|
| **Local Accounts** (on by default) | People sign in with an email address and a WeMailIt password. Options: self-registration (off by default, optionally limited to listed domains) and the two-step verification policy (`administrators_only`, `everyone`, `optional`). | Password sign-in works. Self-registration and two-step verification are not available yet. |
| **Mailbox Login** (on by default) | People sign in with their mailbox address and mail password, checked against the configured mail server or another IMAP server. Options: allowed domains, and "add the mailbox automatically" (on by default). | Settings are saved; signing in this way is not available yet. |
| **Single Sign-On** | Buttons for OpenID Connect providers: Authentik, Keycloak, Microsoft Entra ID, Google, or any other ("Generic"). Up to 10 providers. | Settings are saved; signing in this way is not available yet. |

For each Single Sign-On provider you enter a button name, the issuer URL (Google's is
fixed), the client id and client secret, the scopes (default `openid email profile`),
the claim that holds the email address (default `email`; `preferred_username` for Entra
ID), an optional administrator group, whether new people are created automatically or
must be added by an administrator first, and whether the email address must be
verified (on by default). The provider's redirect URL is
`https://<your server>/auth/oidc/<slug>/callback`, where the slug comes from the button
name when the provider is first saved and never changes afterwards.

The sign-in page asks the server which methods to show (`GET /api/v1/auth/methods`).
That answer is public and contains only what a sign-in page needs: which methods are
on, whether they work in this version, provider button names, and the domains allowed
for Mailbox Login and self-registration. It never contains client ids, secrets or
server addresses.

## Passwords

- At least 12 characters, at most 256, and not the email address.
- Stored only as Argon2id hashes (19 MiB memory, 2 passes, 1 lane). Hashes made with
  older parameters are upgraded at the next successful sign-in.
- Changing your password signs out all your other sessions.

## Sessions

Signing in sets a session cookie (`__Host-wemailit_session`; `HttpOnly`, `Secure`,
`SameSite=Lax`). The server stores only a hash of it.

| | Ends after no activity for | Ends at the latest after |
|---|---|---|
| Normal session | 12 hours | 7 days |
| Recovery session | 15 minutes | 1 hour |

Each person can have at most 20 sessions; signing in again beyond that ends the
oldest. Signing in replaces the session the browser already had. Signing out ends the
session on the server, not only in the browser.

Requests that change something must come from the WeMailIt page itself: the server
checks the `Origin` and `Sec-Fetch-Site` headers and a per-session `X-CSRF-Token`
header.

## Wrong Passwords and Lockouts

Wrong passwords get the same answer, after the same amount of work, whether or not the
account exists.

| Limit | Value |
|---|---|
| Sign-in attempts per client address | 60 per minute |
| Failed sign-ins per client address | 30 per 15 minutes |
| Failed sign-ins per email address | after 5 in a row: locked for 30 seconds, doubling with each further failure up to 15 minutes; forgotten after a day without failures |

A locked account answers `429 rate_limited` with a `Retry-After` header, even for the
right password, until the lock ends. Anyone who knows an email address can therefore
keep that account locked for up to 15 minutes at a time; the administrator always has
the [recovery sign-in](#recovery-sign-in), which counts separately.

IPv6 clients are counted per /64 network. Counters are kept in memory: they reset when
the server restarts. Run one WeMailIt server per data directory.

## Recovery Sign-In

If the administrator cannot sign in normally (for example Local Accounts was turned
off and the single sign-on provider is down), use the recovery sign-in: open `/recovery` on the server (for example `https://webmail.example.com/recovery`).
The page asks for the administrator's email address and password. Without a browser,
use the API; the request works like `POST /api/v1/auth/login` (see `api/openapi.json`):

```text
POST /api/v1/auth/recovery   {"email": "...", "password": "..."}
```

- It works **only for administrators**, with their WeMailIt password, and **even when
  Local Accounts is off**.
- It is not linked from the sign-in page; the last step of setup shows the address.
- It gives a short recovery session (15 minutes idle, 1 hour at most), long enough to
  fix the sign-in settings through the administrator settings API (there are no
  settings pages yet).
- It is limited much more strictly: 10 attempts per 15 minutes per client address;
  after 3 failures for an email address, locked for 1 minute, doubling up to 1 hour.
- Every failed attempt, every lockout and every recovery sign-in is recorded in the
  audit log.

## Administrator Settings and Audit Log

Administrators can read and change the general settings, the sign-in methods and the
mail server under `/api/v1/admin/settings/...`, and read the audit log at
`/api/v1/admin/audit-log`. Changes are checked with the same rules as setup.

**Secrets are write-only.** The SSO client secrets and the Mailcow API key are never
sent back; the settings only say whether one is set (`clientSecretSet`,
`apiKeySet`). To keep a secret, leave it out of the update; to replace it, send the new
value; to remove the Mailcow API key, send `null`.

The audit log records: setup code accepted or replaced, setup completed, sign-ins,
recovery sign-ins and failures, lockouts, password changes, settings changes, and
re-encryption after a key change. It never contains passwords, secrets or tokens.

## Behind a Reverse Proxy

Run WeMailIt behind a reverse proxy that terminates TLS. Then:

- Set `WEMAILIT_PUBLIC_URL` to the address people use, e.g.
  `https://webmail.example.com`. Unsafe requests must come from exactly this origin.
  Without it, the server compares the `Origin` header with the `Host` header, so the
  proxy must pass `Host` through unchanged.
- Set `WEMAILIT_TRUSTED_PROXIES` to the proxy's address (or CIDR range) so the server
  uses the client address from `X-Forwarded-For` for rate limits and the audit log. It
  is empty by default: `X-Forwarded-For` is ignored, and every request seems to come
  from the proxy, so all clients share one set of per-address limits.

The cookies are `Secure` and the server sends `Strict-Transport-Security`, so the site
must be served over `https://`. Chrome, Edge and Firefox also accept these cookies on
`http://localhost` and `http://127.0.0.1`; Safari does not.

## Configuration

| Variable | Default | Meaning |
|---|---|---|
| `WEMAILIT_DATA_DIR` | `data` (`/var/lib/wemailit` in the image) | Server database and generated master key |
| `WEMAILIT_SECRET_KEY` | unset | Master key: base64 of 32 random bytes |
| `WEMAILIT_SECRET_KEY_FILE` | unset | File containing the master key (e.g. a Docker secret). Set this or `WEMAILIT_SECRET_KEY`, not both. |
| `WEMAILIT_SECRET_KEY_PREVIOUS` | unset | Older master keys, comma-separated, used only to decrypt during a key change |
| `WEMAILIT_SECRET_KEY_PREVIOUS_FILE` | unset | File with older master keys, one per line |
| `WEMAILIT_PUBLIC_URL` | unset | Public origin, e.g. `https://webmail.example.com` |
| `WEMAILIT_TRUSTED_PROXIES` | unset | Comma-separated proxy IP addresses or CIDR ranges |
| `WEMAILIT_INSECURE_DEV_COOKIES` | `false` | **Local development only.** Drops `Secure` from cookies (and the `__Host-` prefix) and turns off HSTS so sign-in works over plain `http://` on another host name. Never set it on a server others use. |

The other variables (`WEMAILIT_BIND`, `WEMAILIT_WEB_DIR`, `WEMAILIT_LOG`,
`WEMAILIT_LOG_FORMAT`) are listed in [Install](install.md#configuration). There is no
setting to turn off CSRF checks, rate limits or password rules.

### The Master Key

The master key encrypts the stored secrets (SSO client secrets, the Mailcow API key)
with AES-256-GCM, and keys the setup code hash and the CSRF tokens. If no key is
configured, the server generates one on first start and saves it as
`<data dir>/secret.key` (readable only by the server's user on Linux), and logs a
warning saying so.

To generate a key yourself: `openssl rand -base64 32`.

**Changing the key.** Set the new key as `WEMAILIT_SECRET_KEY` (or `_FILE`) and the old
one as `WEMAILIT_SECRET_KEY_PREVIOUS` (or `_FILE`), and restart. The server
re-encrypts every stored secret with the new key and records this in the audit log.
After that the old key is no longer needed; remove it at the next restart. People stay
signed in, but pages that were open before the restart must be reloaded, because the
CSRF tokens are derived from the key.

If the server finds a secret encrypted with a key it does not have, it refuses to start
instead of losing the secret. Restore the right key, or remove the data directory and
set up again.

## Data and Backups

The data directory contains:

| File | Contents |
|---|---|
| `server.db` (plus `server.db-journal` while writing) | SQLite database: setup state, users, password hashes, session hashes, settings, encrypted secrets, audit log |
| `secret.key` | The generated master key, if you did not configure one |
| `.gitignore` | Created with a new data directory so it is never committed by accident |

**Back up the database and the key together.** The database alone is useless for the
encrypted secrets, and anyone with both can decrypt them, so keep backups as private
as the server. If you configure the key through `WEMAILIT_SECRET_KEY[_FILE]`, back up
that key separately.

To back up, either stop the server and copy the directory, or copy a consistent
snapshot while it runs:

```sh
sqlite3 /var/lib/wemailit/server.db ".backup '/backup/server.db'"
```

With Docker Compose the data lives in the named volume `wemailit-data`. The container's
filesystem is otherwise read-only.

## Not Available Yet

- Settings pages in the web UI (use the administrator settings API).
- Using mail after signing in (sessions exist, but the mail API is not built).
- Mailbox Login and Single Sign-On sign-in (their settings are saved and validated;
  `GET /auth/methods` reports them with `available: false`).
- Detecting mail server settings and testing an SSO provider during setup (the server
  answers `501 not_available_yet`).
- Two-step verification, self-registration, adding more users through the web, and
  linking mailboxes to users.
