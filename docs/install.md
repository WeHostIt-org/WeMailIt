# Install

> WeMailIt is in early development. Both options below build from source. Each release
> also has a ready-made web client image and Windows desktop app: see
> [Releases](releases.md).

## Web Client (Docker)

Requirements: Docker with Compose v2 (BuildKit is on by default).

```sh
git clone https://git.wehostit.org/wehostit_public/wemailit.git
cd wemailit
docker compose up -d --build
```

Open <http://localhost:8080>. A new server shows the setup wizard (see
[First Start](#first-start)). You can check that the server is healthy from the command
line:

```sh
curl http://localhost:8080/api/v1/health
# {"status":"ok","name":"WeMailIt","version":"0.1.0"}
```

By default the container only listens on `127.0.0.1`. To reach it from other machines,
put a reverse proxy with TLS (for example the one in front of your Mailcow) in front of
it and set `WEMAILIT_PUBLIC_URL` (see
[Behind a Reverse Proxy](sign-in.md#behind-a-reverse-proxy)). `compose.yaml` trusts
exactly one address, `10.252.57.1`: the documented layout is a reverse proxy **on the
same machine** connecting to `127.0.0.1:8080`, and Docker hands that connection to the
container from the gateway of the `wemailit` network defined in `compose.yaml`
(`10.252.57.0/28`, gateway `10.252.57.1`). For other layouts see
[Reverse Proxy Layouts](#reverse-proxy-layouts). The server refuses to start with an
`https://` public URL and no trusted proxies.

**Exposing WeMailIt directly to the internet or a LAN is not supported.** Always put a
reverse proxy in front of it. The proxy handles TLS, HTTP/2, and slow or abusive
clients. The server's own protections are a backstop, not a replacement:

- A client must send a complete request head within 10 seconds, also between requests
  on a kept-alive connection; otherwise the connection is closed.
- Reading the body and answering must finish within 30 seconds, or the answer is
  `408 Request Timeout`. Sending mail is the one exception: its request may carry
  attachments (up to about 51 MB by default) and wait for the mail server, so it may
  take up to 10 minutes; its body must still arrive within 15 seconds plus one second
  per 128 KiB. Let your reverse proxy allow such bodies and timeouts on
  `POST /api/v1/mail/accounts/{id}/send`.
- A write to a client that stops reading must make progress within 30 seconds;
  otherwise the connection is closed. This measures only stalls: a long upload or a
  long wait for the mail server does not trigger it.
- An attachment download (`GET /api/v1/mail/messages/{id}/attachments/{index}`) must be
  taken within 60 seconds plus one second per 64 KiB; at that deadline the connection is
  reset, whatever else was sent on it. Its answer carries `Connection: close`, and the
  server's download slot is held until the connection has ended, so at most 4 downloads
  (2 per person, 60 a minute per person) hold memory at once: about 4 × (64 + 40) MiB
  with the default limits (the message and the decoded attachment), plus what the
  operating system buffers for each socket. A reverse proxy that buffers whole
  responses moves that memory to the proxy and frees the slot early; let it stream
  downloads, and give it a read timeout of at least the download deadline (about 11
  minutes for 40 MiB).
- Searches (`POST /api/v1/mail/search`, the words in the JSON body, not the URL) run at
  most 2 at a time for the whole server and 2 per person; more are refused with `429`.
- At most 1024 connections are open at once; further connections wait until one
  closes.
- Request bodies are limited to 64 KiB.

### Reverse Proxy Layouts

`WEMAILIT_TRUSTED_PROXIES` must name the address the proxy's connections **arrive
from, as seen inside the container**, and nothing else: every address in it can claim
to be any client, which defeats the per-address sign-in limits. Find the address in the
server log: a request with `X-Forwarded-For` from an untrusted private address logs one
warning naming it.

| Layout | What to trust |
|---|---|
| Proxy on the Docker host (nginx, Caddy, Traefik as a host service) connecting to `127.0.0.1:8080` | The `wemailit` network's gateway, `10.252.57.1` (the `compose.yaml` default). If that subnet is taken on your machine, change the subnet, the gateway and `WEMAILIT_TRUSTED_PROXIES` together. |
| Proxy in another container (for example Mailcow's nginx or a Traefik container) | Attach the proxy to the `wemailit` network with a fixed address (`ipv4_address`, for example `10.252.57.2`), let it connect to `wemailit:8080`, and trust that one address instead of the gateway. |
| Docker Desktop (Windows, macOS) | Connections from the host arrive from Docker Desktop's own forwarding address, not the gateway. Read it from the warning in the log and trust that single address. Docker Desktop is for trying WeMailIt, not for production. |
| Proxy on another machine | Publish the port on the interface the proxy reaches (not `0.0.0.0` if you can avoid it), firewall it to the proxy, and trust the address the proxy's connections arrive from (with Docker's port publishing this is usually the network gateway, not the proxy's own address; check the log). |

At start the server logs a warning for every trusted range that covers a whole private
block or more (an IPv4 prefix of `/16` or shorter, an IPv6 prefix of `/48` or shorter),
for example `10.0.0.0/8`, `172.16.0.0/12` or `192.168.0.0/16`. Trust single addresses or
small ranges instead.

If you change `ports` to listen on all interfaces, keep `WEMAILIT_TRUSTED_PROXIES`
limited to your proxy's address. Otherwise anyone on your network could fake their
client address.

### Filters And Port 4190

Settings → Filters (see [Filters](filters.md)) keeps its rules on the mail server over
ManageSieve. For that, the WeMailIt server must be able to reach **your mail host on TCP
port 4190** (ManageSieve with STARTTLS), in addition to the IMAP and SMTP ports it
already uses. Open 4190 from the WeMailIt server to the mail host in your firewall.

- WeMailIt connects to port 4190 **only on the same host as the account's IMAP server**,
  never on another port, whatever the administrator allows for mail ports (4190 is not
  added to the mail port list, and the mail port list does not widen it).
- **Another filter host.** If the mail server runs ManageSieve on another host, set
  **Sieve Host** for the Mail Server in Admin → Mail Server. Filters then use that host,
  on port 4190, for every Mailbox Login account; it must pass the same connection rules
  as the mail server (the administrator's allow rules, no private or loopback addresses
  unless **Private Network** allows them). Because the saved mail passwords would be sent
  there, changing it asks for Confirm It Is You while Mailbox Login uses the Mail Server,
  deletes the stored mail passwords (everyone signs in again), and is written to the
  audit log (`mail.trust_withdrawn` with `filterServerChanged`).
- In the desktop app, each account can have its own filter host and port (Settings →
  Accounts → Server Settings → **Filters (ManageSieve)**); a new host is confirmed first.
- Without it, Filters shows **Filters Are Not Available On This Server**. Mail, sync and
  sending carry on as before.
- Mailcow serves ManageSieve on port 4190 by default. WeMailIt only talks to it over an
  encrypted connection: a server that does not offer STARTTLS is treated like one
  without a filter service (Filters shows **Filters Are Not Available On This Server**),
  and a certificate that does not verify is shown as an error of the filter service.

### Mail Server Brute-Force Protection

Every Mailbox Login check is an IMAP login **from the WeMailIt server's address**, for
whoever is signing in. Mail servers that block an address after repeated failed logins
(Dovecot's `auth_penalty`, Mailcow's netfilter container, fail2ban) would then block
WeMailIt itself after a few wrong passwords from any one person, and with it Mailbox
Login and mail sync for everyone. Add the address WeMailIt connects from to the mail
server's allow-list:

- Mailcow: add it to the netfilter whitelist (**System → Configuration → Options →
  Fail2ban parameters → Whitelisted networks/hosts**).
- Dovecot: add it to `login_trusted_networks` (which also exempts it from
  `auth_penalty`), or turn the penalty off for it.
- fail2ban: add it to `ignoreip` in the jail for the IMAP server.

WeMailIt then does the per-person limiting itself: Mailbox Login has the same limits as
a WeMailIt password sign-in, keyed on the person's client address and email address
(see [Wrong Passwords and Lockouts](sign-in.md#wrong-passwords-and-lockouts)).

### Mailcow Control

Administrators can see and manage Mailcow from **Administration → Mail Server →
Mailcow**, without opening Mailcow's own admin page. It is off until set up, and the
rest of WeMailIt works without it.

**Setting it up.**

1. In Mailcow: **System → Configuration → Access → API**. Make a read-only key
   (WeMailIt can only view) or a read-write key (WeMailIt can make changes while you
   allow it). Add the address WeMailIt connects from to "Allow API access from these IP
   addresses". If it is missing, the test says that Mailcow does not allow this server,
   which is told apart from a wrong key.
2. In WeMailIt: **Set Up Mailcow Control**, check the address (from the Mail Server set
   in First Time Setup), paste the key and press **Test Connection**. The test reads
   Mailcow's version and domains and finds out what the key may do; it changes nothing.
3. With a read-write key you may turn on **Let WeMailIt Change Things In Mailcow**.
   Saving a new key, and turning changes on, ask **Confirm It Is You** every time.

WeMailIt keeps the key encrypted and never shows or sends it back. It talks to Mailcow
only over HTTPS with a certificate that verifies, and never follows a redirect. If
Mailcow is on a private network, mark the Mail Server with the same host as **Private
Network**.

**What it can do.** Mailboxes, Aliases, App Passwords and Quarantine can make changes:
add mailboxes and aliases, change names, quotas, access by protocol and where an alias
goes, block or allow sign-in, turn a mailbox, alias or app password off or on, make
password reset links, make app passwords and release quarantined mail. The Mail Queue
can retry delivery. Overview, Domains and Logs only show what Mailcow reports. A page
whose items could not all be read shows what it read and marks the rest, with Try Again.
Everything else (DKIM, rate limits, sync jobs, transport maps, TLS policy, spam filter
settings, administrators and API keys, updates and backups) stays in Mailcow's own admin
page, linked under **More In Mailcow**.

- **Nothing is ever deleted from WeMailIt.** Mailboxes, domains, aliases, app passwords
  and mail are deleted only in Mailcow's own admin page. Use **Turn Off** instead: the
  mail is kept.
- The first change in a session asks **Confirm It Is You**. Every change and every
  failed attempt is listed under **Changes** and in the audit log (`mailcow.*`), never
  with a password or key. A recovery sign-in can look but not change anything.
- **Block Sign-In** stops new sign-ins (mail keeps arriving). Mailcow applies it within
  about 5 minutes; an app already signed in may keep working until then.
- **Reset Password** makes a one-time link, valid for 24 hours, that you copy and pass on
  yourself (WeMailIt cannot send mail itself). By default it blocks sign-in until the
  new password is set. The person opens the link and chooses the password on a WeMailIt
  page; WeMailIt passes it to Mailcow and never shows or keeps it. **Add Mailbox** works
  the same way, and by default also adds the person to WeMailIt (role User, no password).
  **Withdraw Link** stops an open link at once (for example when it went to the wrong
  person); the mailbox then stays blocked until you allow sign-in. **Block Sign-In**,
  **Turn Off**, a new link, removing the connection or changing Mailcow's address stop
  it too. A newer link for a mailbox a link blocked carries that block, so using the
  newest link sets the password and allows sign-in. A link never lifts a block you set
  yourself with Block Sign-In; the page says so before you make the link. Links are
  built on the server's configured public address when it has one.
- A quota you set is at least 1 MiB. A quota of 0 in Mailcow means no limit and is shown
  as **No Limit**.
- A new **app password** or reset link is shown once, to copy and pass on; WeMailIt does
  not keep it. Closing it before copying asks first.
- **Try Again** after Mailcow did not answer: state changes and Add Mailbox read Mailcow
  first, so they are not made twice (an Add Mailbox that did go through continues to the
  link). For a new app password WeMailIt cannot tell, so the page offers **Check In
  Mailcow**: if it was made, nobody has its password, and the page offers to turn it
  off. Name, quota, access and alias changes set the same values again, which changes
  nothing more.
- **Quarantine** shows sender, recipient, subject, score and reasons, never the message.
  **Release** delivers it, teaches Mailcow's spam filter that it is not spam, and
  removes it from the quarantine.
- Mailcow is read when a section opens and on **Refresh**, never in the background.

**Refused keys.** Mailcow blocks an address after 10 refused API keys in 10 minutes,
and that block also stops IMAP and SMTP from the address (so Mailbox Login and mail sync
for everyone). WeMailIt never retries a refused key: after a refusal it waits for an
administrator to test or replace the key, and after 3 refusals in 10 minutes it sends
nothing to Mailcow until they are 10 minutes old. Adding the WeMailIt address to
Mailcow's netfilter whitelist (above) also protects against this.

### First Start

On first start the server prints a setup code to its log:

```sh
docker compose logs wemailit | grep "Setup Code"
```

Open the server in a browser and enter it in the setup wizard: see
[First Time Setup](first-time-setup.md). Setup creates the first administrator and signs
you in; after that, people sign in on the sign-in page (see [Signing In](signing-in.md)).

Chromium-based browsers (Chrome, Edge) and Firefox accept the server's `Secure` sign-in
cookies on `http://localhost` and `http://127.0.0.1`; Safari does not, and no browser
does on another host name over plain `http://`. For anything but a quick local try, use
a reverse proxy with TLS.

### Configuration

Set these environment variables in `compose.yaml`:

| Variable | Default in the image | Meaning |
|---|---|---|
| `WEMAILIT_BIND` | `0.0.0.0:8080` | Address and port inside the container |
| `WEMAILIT_WEB_DIR` | `/usr/share/wemailit/web` | Location of the built web UI |
| `WEMAILIT_DATA_DIR` | `/var/lib/wemailit` | Mail database (`mail.db`) and generated master key (a volume) |
| `WEMAILIT_DATABASE_URL`, `WEMAILIT_DATABASE_PASSWORD_FILE`, `WEMAILIT_DATABASE_SCHEMA` | unset (required), unset, `server` | The PostgreSQL 18 database of the server's own data. See [Database](#database). |
| `WEMAILIT_SECRET_KEY`, `WEMAILIT_SECRET_KEY_FILE` | unset (a key is generated in the data directory) | Master key for stored secrets |
| `WEMAILIT_PUBLIC_URL` | unset | Public address, e.g. `https://webmail.example.com`. Needed for Single Sign-On: its redirect URL is made from it. |
| `WEMAILIT_TRUSTED_PROXIES` | unset; `compose.yaml` sets `10.252.57.1` | Reverse proxy addresses whose `X-Forwarded-For` is believed. Required with an `https://` public URL. See [Reverse Proxy Layouts](#reverse-proxy-layouts). |
| `WEMAILIT_AUDIT_MAX_ROWS`, `WEMAILIT_AUDIT_RETENTION_DAYS` | `100000`, `365` | Audit log size and age limits |
| `WEMAILIT_LOG` | `info` | Log level filter, e.g. `debug` or `wemailit_server=debug,info` |
| `WEMAILIT_LOG_FORMAT` | `json` | `json` or `text` |

All sign-in and key variables, including key changes, are described in
[Sign-In: Configuration](sign-in.md#configuration).

#### Database

The server keeps its own data (people, sessions, sign-in settings, stored secrets, the
audit log) in PostgreSQL 18. The shipped `compose.yaml` does not start a database yet;
until it does, point the server at one you run:

| Variable | Meaning |
|---|---|
| `WEMAILIT_DATABASE_URL` | `postgres://user@host:5432/database`. TLS with the server's certificate checked (`sslmode=verify-full`) is the default; `sslmode=require` encrypts without checking the certificate; `sslmode=disable` sends everything, the password included, in plain text and is only for a private network such as a Compose network (the server warns otherwise). Other parameters: `sslrootcert`, `application_name`, `connect_timeout`. |
| `WEMAILIT_DATABASE_PASSWORD_FILE` | A file holding the database password (a Docker or Compose secret). Preferred: a password inside the URL is accepted but warned about. |
| `WEMAILIT_DATABASE_PASSWORD` | The password itself, when no file is used. |
| `WEMAILIT_DATABASE_SCHEMA` | The schema for the server's data, default `server`. Not `public` or `information_schema`. |

Give WeMailIt a database of its own (or at least one no untrusted role can connect to),
and a role of its own. The role needs to own the schema: either let it create the schema
on first start (it then needs `CREATE` on the database), or create the schema for it and
grant nothing more:

```sql
CREATE ROLE wemailit LOGIN PASSWORD '...';
CREATE DATABASE wemailit OWNER wemailit;
-- or, in an existing database, a schema the role owns:
CREATE SCHEMA server AUTHORIZATION wemailit;
```

The server refuses a schema, or tables in it, that belong to another role. Do not put a
connection pooler in transaction mode between WeMailIt and PostgreSQL: the server relies
on settings of its own session.

#### Mail Limits

The server syncs each person's mail with the mail server (see [Mail sync](mail-sync.md)).
These limits protect the server from heavy use and from misbehaving mail servers; the
defaults suit most installations. A value outside the allowed range stops the server at
start with a message naming the variable.

| Variable | Default | Meaning |
|---|---|---|
| `WEMAILIT_MAIL_MAX_ACCOUNTS_PER_USER` | `20` | Mail accounts one person may have |
| `WEMAILIT_MAIL_MAX_MESSAGES_PER_ACCOUNT` | `250000` | Messages stored per mail account |
| `WEMAILIT_MAIL_MAX_CONNECTIONS` | `64` | Mail server connections open at once, whole server (1–10000) |
| `WEMAILIT_MAIL_MAX_CONNECTIONS_PER_USER` | `4` | Mail server connections open at once per person (at most the server-wide value) |
| `WEMAILIT_MAIL_MAX_MESSAGE_MB` | `64` | Largest message downloaded, in MiB (1–256) |
| `WEMAILIT_MAIL_MAX_ATTACHMENT_MB` | `40` | Largest attachment a person can download, in MiB after decoding (1–256). The attachment comes out of its message, so the message must also fit `WEMAILIT_MAIL_MAX_MESSAGE_MB` (base64 makes a 40 MiB file about 54 MiB). A person can run 2 downloads at once and 60 a minute, the whole server 4. |
| `WEMAILIT_MAILBOX_LOGIN_CONCURRENCY` | `4` | Mailbox Login password checks running at once, whole server (1–64) |
| `WEMAILIT_MAILBOX_LOGIN_MAX_PEOPLE` | `1000` | Most people Mailbox Login creates automatically (1–1000000). When reached, a Mailbox Login for a new address gets the usual `401` and an `auth.mailbox_people_limit` audit entry; people already created keep signing in. |
| `WEMAILIT_SSO_MAX_PEOPLE` | `1000` | Most people Single Sign-On creates (1–1000000). When reached, a sign-in with a new identity is refused (`auth.sso_refused`, reason `people_limit`); people already linked keep signing in. See [Sign-In](sign-in.md#single-sign-on). |
| `WEMAILIT_BACKGROUND_SYNC_MINUTES` | `5` | How often, in minutes, the server syncs each account by itself (0–1440; `0` turns background sync off). Only the accounts of people seen in the last 30 minutes are synced, and background syncs use at most a quarter of `WEMAILIT_MAIL_MAX_CONNECTIONS`. See [Mail sync: Background Sync](mail-sync.md#background-sync). |
| `WEMAILIT_IMAGES_DENY` | unset | Extra addresses **Load Images** never fetches pictures from: a comma-separated list of IPv4 and IPv6 addresses and CIDR ranges, for example `203.0.113.7, 2001:db8:5::/48`. **List the server's own public addresses** (and any public address of your network that should never be fetched from, such as a router's or a NAS's): private, loopback and cloud metadata addresses are always refused, but a picture address that points back at the server's own public address is not otherwise known to be yours. The list can only refuse more, never allow anything. A wrong entry stops the server at start with a message naming it. See [Mail Window: Loading Remote Images](mail-window.md#loading-remote-images). |

**HTML mail.** Each time a formatted (HTML) message is prepared for display, the server
cleans it in a short-lived helper process: the same `wemailit-server` executable,
started by the server itself with a memory limit and stopped if it runs past the
display time limit (2 seconds, plus 1). A message that would need more is shown as
plain text with a notice, and the server is not affected. Results are remembered, so
opening the message again starts no new process.

| Variable | Default | Meaning |
|---|---|---|
| `WEMAILIT_HTML_WORKER_MEMORY_MB` | `256` | Memory limit of one helper process, in MiB (250–65536). 250 MiB is what the largest messages the HTML limits let through need (2 MiB of HTML with 5 MiB of inline images; the heaviest measured needed about 60 MiB, plus room for shapes not measured); a lower value stops the server at start with a message saying so. A typical message needs a few MiB. See **Memory planning** below. |
| `WEMAILIT_HTML_WORKER` | `process` | `process`, or `in-process` for development only: HTML mail is then cleaned inside the server, without the memory limit or the kill. A release build refuses to start with `in-process` unless `WEMAILIT_HTML_WORKER_ALLOW_IN_PROCESS` is also set (see below); a development build only logs a warning. |
| `WEMAILIT_HTML_WORKER_ALLOW_IN_PROCESS` | unset | Set to `1` to let a release build start with `WEMAILIT_HTML_WORKER=in-process`, for example to diagnose a host where the helper process cannot start. Never needed otherwise: without the helper process, one hostile message can take the whole server down. |

**Memory planning.** Up to 4 helper processes run at once (2 per person), each limited
to `WEMAILIT_HTML_WORKER_MEMORY_MB`: plan for **4 × 256 MiB = 1 GiB** at the default on
top of the server's own memory in the worst case (4 × the value you set if you change
it). They exist only while a message is being prepared (well under a second each), and
results are remembered. Give the container a memory limit that covers the server plus
that total, for example `mem_limit: 2g` in `compose.yaml` (a commented suggestion is in
the shipped file), so that a surprise stays inside the container. Each helper process
asks the kernel to stop it first when memory runs out (`oom_score_adj` 1000), so the
server keeps running and only that message is shown as text.

**Production is the Linux container.** On Linux the memory limit is an operating-system
limit (`RLIMIT_DATA`, with `RLIMIT_AS` and a CPU-time limit as backstops), the helper
process is kept out of core dumps, and it is the kernel's first choice when memory runs
out. The Windows (and macOS) build's limit is for development only: it is a limit in
the server's memory allocator, which counts the Rust heap but not thread stacks, and
there is no CPU-time limit (the wall-clock kill still applies). Do not deploy the
Windows build as a server.

At start the server logs which limits apply, and checks once that the helper process
starts and works; if it cannot (for example the executable is on a `noexec` mount), it
logs an error and HTML mail is shown as text. A helper process that cannot start or set
up its limits later (memory pressure, for example) makes the message show as text with
a "try again" notice, is not remembered, and is logged as an error at most once a
minute. The helper needs no shell, no writable file and no extra permission: it runs as
the same user, under the same read-only filesystem and `no-new-privileges` settings, so
the shipped `compose.yaml` and image need no change.

**Upgrading.** On Linux the server starts its helper processes from its own running
image (`/proc/self/exe`), so replacing the executable on disk (an upgrade in place)
does not affect a running server: it keeps using the version it started with until it
is restarted, and then uses the new one. With the container image, upgrading replaces
the container anyway. On other platforms the server starts the file it was started
from, so restart it after replacing that file; until then, HTML mail may be shown as
text with a notice if the old server and the new file do not match.

Other mail limits (time limits, cache sizes) use the engine's built-in values and
cannot be changed. Two of them matter for planning: Mailbox Login checks also wait for
their own pool of 8 mail server connections (separate from the connections used for
sync, so a busy sync cannot stop sign-in and a flood of sign-ins cannot stop sync), and
one client address can have at most 2 checks running or waiting at a time (more get
`429`). There is no setting that turns off TLS certificate checks or the mail server
connection policy.

**A mail server on a private network.** The connection policy allows exactly the
configured (host, port) pairs. A Mail Server given as a private IP address (for
example `10.0.0.5`) is allowed as it is. A Mail Server given as a **host name** that
resolves to a private address (for example Mailcow on the same LAN, reached as
`mail.example.com` through local DNS) is refused, unless the administrator states that
the mail server is on a private network: tick **This Mail Server Is On A Private
Network** on the Mail Server step of [First Time Setup](first-time-setup.md), or later
send `"privateNetwork": true` with the Mail Server through
`PUT /api/v1/admin/settings/mail-server` (there is no Administration page for it yet;
default `false`). The statement applies to all configured mail endpoints
(including Mailbox Login's custom IMAP server), and only to those (host, port) pairs;
cloud metadata addresses (such as `169.254.169.254`) stay refused even then.

**Detect Settings during setup.** The Mailcow step's **Detect Settings** is the one
setup action that connects out: from the server, to the host typed, on TCP 993 (IMAP,
TLS), 587 (SMTP, STARTTLS), 4190 (ManageSieve, STARTTLS) and 443 (one HTTPS `PROPFIND`
to `/SOGo/dav/`, no redirect followed), after one DNS lookup, at no more than two of
the name's addresses. It is stricter than saving: a private IP address also needs
**This Mail Server Is On A Private Network** ticked, and loopback, link-local,
metadata, shared and reserved addresses are never contacted. Your firewall needs no
rule for it beyond what mail itself uses. It needs the setup session, ends when setup
is complete, and is limited (one at a time per setup session and two on the server;
ten per setup session, ten per client address and a hundred per server every 15
minutes). Ticking **Private Network** is the caller's own statement: anyone holding
the Setup Code can use Detect Settings to see whether those four ports answer on hosts
of your private network, so keep the Setup Code to yourself and finish setup promptly.

#### Data and Backups

The data volume holds `server.db` (people, settings, encrypted secrets including
mailbox passwords, audit log), `mail.db` (each person's synced mail, no passwords) and,
unless you configured one, the master key `secret.key`.

The container runs as an unprivileged user (UID 10001) with a read-only filesystem and
has a built-in health check (`wemailit-server --healthcheck`). Its only writable
location is the data volume (`wemailit-data` in `compose.yaml`, mounted at
`/var/lib/wemailit`). Back it up, `server.db` and `mail.db` from the same time, together
with the master key: see [Data and Backups](sign-in.md#data-and-backups).

#### Locked Out Of Two-Step Verification

If an administrator lost both their authenticator app and their recovery codes and no
other administrator can reset them, turn two-step verification off for them from the
server. It works while the server is running, signs them out everywhere, forgets their
trusted browsers and is recorded in the audit log:

```sh
docker compose exec wemailit wemailit-server reset-two-step dana@example.com --reason "lost phone"
```

Then sign in with the password and set it up again. See
[Two-Step Verification](sign-in.md#two-step-verification).

### Install WeMailIt On Your Phone Or Computer

The web client can be installed as an app, so it opens in its own window with its own
icon. It only works when the server is reached over HTTPS (behind your reverse proxy).
Open WeMailIt in the browser, then:

- **Android (Chrome):** open the browser menu and choose **Install App** (or **Add To
  Home Screen**).
- **iPhone and iPad (Safari):** tap **Share**, then **Add To Home Screen**.
- **Windows, macOS and Linux (Chrome or Edge):** click the install icon at the right of
  the address bar, or choose **Install WeMailIt** in the browser menu.

The installed app is the same web client and needs the server: it does not keep mail for
reading offline (without a connection it shows **WeMailIt Cannot Reach The Server**),
it does not show new-mail notifications yet, and the layout is not yet made for phone
screens.

## Desktop App

There are no installers yet. To build and run the desktop app from source, follow
[Development](development.md#desktop-app). Planned installer formats: NSIS (`.exe`) on
Windows, `.deb` and AppImage on Linux.
