# Sign-In

This page covers how people sign in to the WeMailIt web server, how the
administrator gets back in when something breaks, and where the server keeps its data.
For the first start, see [First Time Setup](first-time-setup.md); for what people see on
the sign-in page, see [Signing In](signing-in.md).

> **What works today.** Local accounts with passwords, Mailbox Login, sessions, the
> sign-in page, the recovery sign-in page, reading your own mail (read-only) and the
> administrator settings API. There are no settings pages in the web UI yet. Single
> Sign-On can be configured but **does not work yet**; see
> [Not Available Yet](#not-available-yet).

## Sign-In Methods

An administrator chooses the methods during setup and can change them later. At least
one method must stay on.

| Method | What it means | Status |
|---|---|---|
| **Local Accounts** (on by default) | People sign in with an email address and a WeMailIt password. Options: self-registration (off by default, optionally limited to listed domains) and the two-step verification policy (`administrators_only`, `everyone`, `optional`). | Password sign-in works. Self-registration and two-step verification are not available yet. |
| **Mailbox Login** (on by default) | People sign in with their mailbox address and mail password, checked against the configured mail server or another IMAP server. Options: allowed domains, and "add the mailbox automatically" (on by default). | Works; see [Mailbox Login](#mailbox-login). Available only when the IMAP server it checks with is configured. |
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

## Mailbox Login

A Mailbox Login is `POST /api/v1/auth/login` with `"method": "mailbox_login"`; the
sign-in page sends it when **Mail Account** is chosen. WeMailIt asks the mail server
whether the password is right by logging in over IMAP, and keeps no WeMailIt password
for the person.

**Which server checks the password.** Only the IMAP server the administrator
configured: the Mail Server's (the default) or the custom IMAP server set for Mailbox
Login. Never a host taken from the email address or the request. The connection must
use TLS (implicit TLS or STARTTLS) with a valid certificate, and goes through the mail
engine's [connection policy](#mail-servers-and-the-connection-policy).

**Order of checks.**

1. Setup must be complete (`409`), and Mailbox Login on (`403 method_disabled`).
2. The **same limits as a WeMailIt password sign-in** ([below](#wrong-passwords-and-lockouts)),
   with the same keys: a locked or throttled attempt gets `429` and **the mail server
   is not contacted**.
3. The address must be valid and at an allowed domain, and a password given; otherwise
   the uniform failure below, without contacting any server.
4. A free slot among the Mailbox Login checks running server-wide
   (`WEMAILIT_MAILBOX_LOGIN_CONCURRENCY`, default 4; waiting at most 5 seconds, else
   `429` "The server is busy").
5. The IMAP login, within 15 seconds.

**Every failure looks the same:** `401 invalid_credentials` with the same body, for a
wrong password, an unknown mailbox, a disallowed domain, a malformed address, the mail
server being unreachable or too slow, and a mailbox whose WeMailIt person is an
administrator or disabled. No WeMailIt account is looked up until the mail server has
accepted the password, so the time taken does not reveal whether a WeMailIt account
exists. A refused password counts against the limits like a wrong WeMailIt password; an
unreachable mail server does not (it is recorded as `auth.mailbox_check_unavailable`).
The real cause is in the server log, without the address or password.

**Mailbox Login and WeMailIt accounts.** The sign-in page (the client) chooses the
method; the server never tries the other password. People are matched by email address:
a successful Mailbox Login signs in the person with that address, or creates one with
the role **user**. If that person is an **administrator**, the sign-in is refused (the
uniform `401`): administrators always sign in with their WeMailIt password, so whoever
controls the mail server cannot become a WeMailIt administrator. A person who has both
a WeMailIt password and a mailbox can use either; the session records which.

**What is stored, and when.** Nothing for a failed attempt. After a successful one,
when "add the mailbox automatically" is on **and** the password was checked by the Mail
Server (not a custom IMAP server, whose sending side WeMailIt does not know), the
mailbox is added to the person's mail and the mailbox password is stored encrypted (see
[Stored Mailbox Passwords](#stored-mailbox-passwords)). If the mailbox was added before,
only its stored password is replaced. Adding it runs for at most 8 seconds before the
sign-in answers; it then finishes in the background, and a failure is logged without
undoing the sign-in.

**When the mailbox password changes.** The mail server does not tell WeMailIt. The next
sync or message download that the mail server refuses with the stored password deletes
the stored password and ends **every Mailbox Login session** of that person; the
request answers `401` for a Mailbox Login session (the person signs in again with the
new password, which stores it again), or `422 mail_authentication_failed` for a session
started with a WeMailIt password, which stays signed in. This is recorded in the audit
log as `mail.password_rejected`.

### Stored Mailbox Passwords

Mailbox passwords are stored in the `mail_secrets` table of `server.db`, one row per
person, mail account and kind of password:

- Encrypted with the master key (AES-256-GCM). The associated data names the owner,
  account and kind (`mail_account_secret/owner/user:<id>/account/<id>/<kind>`), so an
  encrypted value copied to another row, person or account does not decrypt.
- Each row records the id of the key that encrypted it; changing the master key
  re-encrypts them at start with the other stored secrets.
- Written only after the mail server accepted the password, and only for an existing,
  active person.
- Deleted:
  - when the mail account is removed (all of the account's rows, in one transaction);
  - when the person is deleted (the rows reference the person) or disabled (a database
    trigger);
  - when the mail server refuses the stored password (see above).

The mail itself (accounts, folders, messages, cached message text) is in a separate
file, `mail.db`, which never contains passwords. See [Data and Backups](#data-and-backups).

### Mail Servers and the Connection Policy

The server's mail engine connects only to the mail servers the administrator configured:
the Mail Server's IMAP and SMTP host and port, and Mailbox Login's custom IMAP server.
On top of that, it refuses loopback, private and other internal addresses unless one of
those configured hosts is such an address (for example a mail server on the local
network). The list is rebuilt at start and whenever the Mail Server or the sign-in
settings change, so mail accounts stop reaching a server the administrator removed.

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

Wrong passwords get the same answer (`401 invalid_credentials`), after the same amount
of work, whether or not the account exists. Every refusal by a limit is
`429 rate_limited` with a `Retry-After` header, and looks the same for real and
unknown email addresses.

| Limit | Value |
|---|---|
| Sign-in attempts per client address | 60 per minute |
| Failed sign-ins per client address | 30 per 15 minutes |
| Failed sign-ins for one email address **from one client address** | after 5 in a row: that address is locked out of that account for 30 seconds, doubling with each further failure up to 15 minutes; forgotten after a day without failures |
| Password checks per email address from addresses that never signed in to it | 20 at once, then one more every 3 minutes (about 20 per hour) |
| Password checks for sign-ins from addresses that never signed in to that account, whole server | 300 per minute |

**Locks are per address, so an attacker cannot lock you out.** Wrong passwords from
one place lock out only that place. Someone guessing your password from elsewhere does
not stop you signing in from your usual addresses. A client address that has signed in
to an account successfully is remembered for that account for 30 days (in memory). It
skips the per-account and server-wide limits for that account. It is still subject to
its own lock and the per-address limits.

**Guessing from many addresses is still limited.** Each email address has a slow
budget of password checks for addresses it has not seen before. When it runs out, new
addresses get `429` until it refills. This is recorded in the audit log as
`auth.account_throttled`. The server-wide ceiling stops one botnet from making the
server check thousands of passwords per minute.

What this means in practice: if someone attacks your account from many addresses,
signing in from a new address (say, a new phone network) can be refused for a few
minutes. Signing in from where you signed in before keeps working. The administrator
also has the [recovery sign-in](#recovery-sign-in), which has its own limits.

**Changing your password** (`POST /auth/password`) is limited per person, not per
address. After 5 wrong current passwords in a row, password changes are locked for 30
seconds, doubling up to 15 minutes. Failed sign-ins by others never block it.

**Busy server.** Checking a password takes real work (Argon2id), so the server checks
only a few at a time and keeps a short queue:

| Kind of check | At once | Waiting at most |
|---|---|---|
| Sign-in | 2 | 8 requests |
| Recovery sign-in | 1 | 2 requests |
| Signed-in work: password changes, setup, upgrading old hashes | 1 | 16 requests |

A request that finds its queue full, or waits more than 5 seconds, is answered at once
with `429 rate_limited` and `Retry-After: 2` ("The server is busy"). Each kind has its
own capacity, so a flood of sign-in attempts cannot block recovery sign-ins or password
changes.

IPv6 clients are counted per /64 network and also per /48 network with eight times the
limit, so a client with many /64s cannot multiply its limits.

Counters are kept in memory: they reset when the server restarts (see
[Known limitations](#known-limitations)). Run one WeMailIt server per data directory.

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
  after 3 failures for an email address from one client address, that address is
  locked for 1 minute, doubling up to 1 hour; each email address has a budget of 10
  checks from addresses it has not seen before, refilling one every 6 minutes.
- Its limits and lock are separate from normal sign-in, and it has its own capacity
  for password checks. So an attacker hammering normal sign-in does not lock it.
  However, an attacker who guesses at the recovery sign-in for your email address can
  slow your use of it from a new address, as described above.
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

**Changing where a secret is sent requires the secret again.** If you change an SSO
provider's issuer URL, or the Mailcow host, the stored secret would otherwise be sent to
the new address. So the update must include the secret again (or, for the Mailcow key,
`null`). Otherwise it is refused with `422` naming the field (`clientSecret` or
`apiKey`, code `resend_required`). The audit log records the change
(`issuerChanged`, `hostChanged`).

**Host names.** Mail server host names are lowercased, and a trailing dot is removed;
IP addresses are written in their standard form. Names that look like numbers but are
not valid addresses (for example `0x7f.1` or `127.1`) are refused. The mail engine also
checks every address it connects to (its connection policy refuses loopback, private
and other internal addresses unless allowed), so a host name that resolves to an
internal address is stopped there.

**Turning a sign-in method off ends its sessions.** Turning Local Accounts off ends
every session signed in with a WeMailIt password. The same applies to Mailbox Login,
and to Single Sign-On or one removed SSO provider. Two kinds of session are kept:
recovery sessions, and the session of the administrator making the change. The number
of sessions ended is in the audit entry (`sessionsRevoked`).

The audit log records: setup code accepted or replaced, setup completed, sign-ins,
recovery sign-ins and failures, lockouts, account budget refusals, password changes,
settings changes, and re-encryption after a key change. It never contains passwords,
secrets or tokens.

Events caused by requests without a session (failed recovery sign-ins, lockouts) have
the actor `anonymous`. What the request named, such as the typed email address, is kept
in `details.target`. Control characters are replaced by `?` and the text is cut to 100
characters. Repeats of the same event for the same target within 15 minutes update one
entry (`details.count`, `details.lastAt`, `details.lastClientIp`) instead of adding
new ones.

The audit log is kept within limits, checked on every write and at start:

| Variable | Default | Meaning |
|---|---|---|
| `WEMAILIT_AUDIT_MAX_ROWS` | `100000` | Most entries kept (at least `1000`); the oldest are deleted first. Anonymous entries may use at most half, so they cannot push out administrator actions. |
| `WEMAILIT_AUDIT_RETENTION_DAYS` | `365` | Entries older than this are deleted; `0` keeps entries until the row limit is reached |

## Behind a Reverse Proxy

Run WeMailIt behind a reverse proxy that terminates TLS. Then:

- Set `WEMAILIT_PUBLIC_URL` to the address people use, e.g.
  `https://webmail.example.com`. Unsafe requests must come from exactly this origin.
  Without it, the server compares the `Origin` header with the `Host` header, so the
  proxy must pass `Host` through unchanged.
- Set `WEMAILIT_TRUSTED_PROXIES` to the proxy's address (or CIDR range) so the server
  uses the client address from `X-Forwarded-For` for rate limits and the audit log.
  Without it, `X-Forwarded-For` is ignored and every request seems to come from the
  proxy, so all clients share one set of per-address limits. One attacker could then
  use them up for everyone.

The server protects against getting this wrong:

- With an `https://` `WEMAILIT_PUBLIC_URL` and no `WEMAILIT_TRUSTED_PROXIES`, it
  **refuses to start**. An https public URL means TLS ends at a proxy, and every
  supported setup has one, so this combination is always a mistake. The local quick
  start (no public URL) and `http://` development URLs are not affected.
- Listening on a non-loopback address without trusted proxies logs a warning at start.
- The first request that arrives from a private or loopback address with a forwarding
  header (`X-Forwarded-For`, `Forwarded`, `X-Real-IP`), while that address is not
  trusted, logs one warning naming the address.

The `compose.yaml` in the repository trusts loopback and private ranges, which is
right for a proxy on the same machine or in another container while the port is
published on `127.0.0.1` only. If you publish the port on other interfaces, list only
your proxy's address.

The cookies are `Secure` and the server sends `Strict-Transport-Security`, so the site
must be served over `https://`. Chrome, Edge and Firefox also accept these cookies on
`http://localhost` and `http://127.0.0.1`; Safari does not. Unsafe requests with an
`http://` `Origin` are refused, except from `localhost` and loopback addresses (or
with `WEMAILIT_INSECURE_DEV_COOKIES`); the scheme, host and port must all match.

## Configuration

| Variable | Default | Meaning |
|---|---|---|
| `WEMAILIT_DATA_DIR` | `data` (`/var/lib/wemailit` in the image) | Server database and generated master key |
| `WEMAILIT_SECRET_KEY` | unset | Master key: base64 of 32 random bytes |
| `WEMAILIT_SECRET_KEY_FILE` | unset | File containing the master key (e.g. a Docker secret). Set this or `WEMAILIT_SECRET_KEY`, not both. |
| `WEMAILIT_SECRET_KEY_PREVIOUS` | unset | Older master keys, comma-separated, used only to decrypt during a key change |
| `WEMAILIT_SECRET_KEY_PREVIOUS_FILE` | unset | File with older master keys, one per line |
| `WEMAILIT_PUBLIC_URL` | unset | Public origin, e.g. `https://webmail.example.com` |
| `WEMAILIT_TRUSTED_PROXIES` | unset (set in `compose.yaml`) | Comma-separated proxy IP addresses or CIDR ranges. Required with an `https://` public URL. |
| `WEMAILIT_AUDIT_MAX_ROWS` | `100000` | Audit log size limit; see [above](#administrator-settings-and-audit-log) |
| `WEMAILIT_AUDIT_RETENTION_DAYS` | `365` | Audit log retention; `0` = no age limit |
| `WEMAILIT_MAILBOX_LOGIN_CONCURRENCY` | `4` | Mailbox Login password checks running at once, server-wide (1–64) |
| `WEMAILIT_MAIL_*` | see [Install](install.md#mail-limits) | Mail engine limits |
| `WEMAILIT_INSECURE_DEV_COOKIES` | `false` | **Local development only.** Drops `Secure` from cookies (and the `__Host-` prefix) and turns off HSTS so sign-in works over plain `http://` on another host name. Never set it on a server others use. |

The other variables (`WEMAILIT_BIND`, `WEMAILIT_WEB_DIR`, `WEMAILIT_LOG`,
`WEMAILIT_LOG_FORMAT`) are listed in [Install](install.md#configuration). There is no
setting to turn off CSRF checks, rate limits or password rules.

### The Master Key

The master key encrypts the stored secrets (SSO client secrets, the Mailcow API key,
mailbox passwords) with AES-256-GCM, and keys the setup code hash and the CSRF tokens. If no key is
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
| `server.db` (plus `server.db-journal` while writing) | SQLite database: setup state, users, password hashes, session hashes, settings, encrypted secrets (including mailbox passwords), audit log |
| `mail.db` (plus its `-wal` and `-shm` files while running) | The mail engine's database: each person's mail accounts, folders, message headers and cached message text. No passwords. |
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
sqlite3 /var/lib/wemailit/mail.db ".backup '/backup/mail.db'"
```

`mail.db` holds people's mail, so protect its backups like the mail server's. It can
be left out of a backup: after a restore without it, people press Sync to fetch their
mail again, but mailboxes added automatically are then missing until each person signs
in with their Mail Account again. Restore `server.db` and `mail.db` from the same time
when you can.

With Docker Compose the data lives in the named volume `wemailit-data`. The container's
filesystem is otherwise read-only.

## Known Limitations

- **Rate limit state resets on restart.** Locks, budgets, counters and remembered
  client addresses are kept in memory. Restarting the server clears them, so an
  attacker who can make the server restart gets a fresh set of attempts. Each table
  is capped at 100 000 entries; when one is full, expired entries are removed first,
  then those closest to expiring.
- **Someone who can write to the database can roll back a secret.** Secrets are
  encrypted and tied to their name, but not to a version. Someone with write access to
  `server.db` but without the key can replace a secret with an older encrypted value
  of the same secret (for example from a backup). The server cannot tell. Protect the
  database as carefully as the key.
- **A key passed as an environment variable stays in the process environment.** With
  `WEMAILIT_SECRET_KEY` (or `_PREVIOUS`), the key remains readable to anyone who can
  inspect the process (for example `/proc/<pid>/environ` as the same user, or
  `docker inspect`). Prefer `WEMAILIT_SECRET_KEY_FILE` with a Docker secret or a file
  readable only by the server's user.

- **A deleted or disabled person's mail stays in `mail.db`.** Their stored mailbox
  passwords are deleted at once, so nothing more is fetched, but the mail already
  synced is not purged from `mail.db` yet.
- **Mail server ports are allowed for every configured host.** The connection policy
  allows the configured hosts and the configured ports, but not each host only with its
  own port.

## Not Available Yet

- Settings pages in the web UI (use the administrator settings API).
- Single Sign-On sign-in (its settings are saved and validated; `GET /auth/methods`
  reports providers with `available: false`).
- Writing and sending mail, adding or removing mail accounts yourself, and
  downloading attachments (the mail API is read-only apart from Sync).
- Detecting mail server settings and testing an SSO provider during setup (the server
  answers `501 not_available_yet`).
- Two-step verification, self-registration, and adding more users through the web
  (people who use Mailbox Login are created when they first sign in).
