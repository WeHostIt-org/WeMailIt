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
on settings of its own session, and on session locks that keep two servers from
importing the same old file or setting up the same schema at once (see
[Upgrading To PostgreSQL](#upgrading-to-postgresql)). Connect directly, or through a
pooler in session mode.

Create the database with the `UTF8` encoding (the default of most installations). The
server refuses to start on a database with another encoding.

#### Upgrading To PostgreSQL

Earlier versions kept the server's own data in `server.db` in the data directory. When
this version starts and finds `server.db` there while the PostgreSQL schema has no
server data yet, it carries everything over before it starts serving: people, password
hashes, sessions (nobody is signed out), two-step verification, single sign-on links,
settings, stored mail passwords and the audit log. The start-up log says
`importing the old server database into PostgreSQL`, one line per table with its row
count, then `imported the old server database into PostgreSQL and checked every row`.
Every row is read back and compared before anything is kept. It takes seconds.

**Before you upgrade, stop the old server** and back up the data volume. The import
copies `server.db` (with its `-journal` and `-wal` files) and refuses a file that
changes while it is being read, but it cannot tell an old server that is running and
idle.

The import reads only a copy, in `import-tmp` inside the data directory (made new by
each import; owner-only on Linux, on Windows it has the data directory's permissions).
The copy is removed when the import ends, and again at every start if a crash left it;
if it cannot be removed, every start warns until you delete it. Other servers starting
on the same schema meanwhile wait (the log says `another WeMailIt server is importing`
every 30 seconds) and then start on the imported data.

`server.db` and its side files must be plain files. A link, a directory or a file with
a second name (a hard link) at that name stops the start, even after an import: move it
away, or put the file itself there.

**Afterwards**, the old file is renamed in the same directory, never deleted:

```text
/var/lib/wemailit/server.db.imported-20261130T120000Z
```

(the time is the import's, in UTC; `-journal`, `-wal` or `-shm` files next to it are
renamed the same way, for example `server.db.imported-20261130T120000Z-journal`). A
file is never replaced: if the new name is taken by another file, both are left as they
are and the log says so. The start-up log names the renamed file at every start, and
from 30 days after the import on warns that it is still there: it holds password
hashes, sealed mailbox passwords and authenticator secrets. Once the new version has run
well, delete it (with its side files) yourself, or move it where only administrators
can read it. On Linux it is made owner-only; on Windows it keeps the data directory's
permissions, so make sure only administrators can read that directory.

**If the import fails**, nothing is changed: the schema stays empty, `server.db` keeps
its name and contents, and the server refuses to start with a message saying why (a
table, column and row number, never a value). It does not start empty, because that
would offer First Time Setup to whoever opens it first. Fix the cause and start again,
or go back to the previous version until then. A damaged file (text with a NUL
character, a broken reference) needs a backup; a file from a newer WeMailIt needs that
newer WeMailIt. A file that is not what an old WeMailIt server made (views, extra
triggers, virtual tables, values above 16 MiB, more than 1 GiB in all) or that keeps
SQLite busy for more than 2 minutes is refused as damaged or crafted. If the connection
to PostgreSQL is lost during the final commit, the message says the import may or may
not have been saved: start again, and the server finishes it or imports anew.

**Going back** to the previous version after a successful import: stop WeMailIt, then
rename the old file and **each side file that is there** back, together. A `-journal`
file is SQLite's record of a change the old server had not finished; without it next to
`server.db`, SQLite cannot undo that change and the old server may open a damaged file.
A `-wal` file holds changes not yet written into `server.db`; without it they are lost.
The `-shm` file is only an index SQLite makes again: delete it. With the time of your
import in place of the example's:

```sh
cd /var/lib/wemailit
mv server.db.imported-20261130T120000Z server.db
[ -e server.db.imported-20261130T120000Z-journal ] && mv server.db.imported-20261130T120000Z-journal server.db-journal
[ -e server.db.imported-20261130T120000Z-wal ] && mv server.db.imported-20261130T120000Z-wal server.db-wal
rm -f server.db.imported-20261130T120000Z-shm
```

```powershell
Set-Location C:\ProgramData\WeMailIt   # your data directory
Rename-Item server.db.imported-20261130T120000Z server.db
if (Test-Path server.db.imported-20261130T120000Z-journal) { Rename-Item server.db.imported-20261130T120000Z-journal server.db-journal }
if (Test-Path server.db.imported-20261130T120000Z-wal) { Rename-Item server.db.imported-20261130T120000Z-wal server.db-wal }
Remove-Item server.db.imported-20261130T120000Z-shm -ErrorAction SilentlyContinue
```

Then start the previous version. It never used PostgreSQL. Changes made since the import
(new people, sign-ins, settings) exist only in PostgreSQL and are not in the old file.

To start this version again after going back, choose one of the two copies of your
data first, because both have changed since the import:

- **keep the data in PostgreSQL**: move `server.db` (and its side files) out of the
  data directory; or
- **use the file**: empty the schema (`DROP SCHEMA server CASCADE;` as the database
  owner, after a backup); the server then imports the file again.

If you do neither, the server refuses to start with a message naming both: it imports
only into a schema without server data, never twice, and never picks one copy for you.
The same happens when a different `server.db` (a restored backup) is put there after an
import.

If the schema already holds server data that was not imported (you started the new
version on an empty data directory first), a `server.db` put there later is ignored
with a warning.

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

The server's own data (people, settings, encrypted secrets including mailbox passwords,
audit log) is in PostgreSQL (see [Database](#database)). The data volume holds `mail.db`
(each person's synced mail, no passwords), unless you configured one, the master key
`secret.key`, and after an upgrade the renamed old `server.db.imported-...` (see
[Upgrading To PostgreSQL](#upgrading-to-postgresql)).

The container runs as an unprivileged user (UID 10001) with a read-only filesystem and
has a built-in health check (`wemailit-server --healthcheck`). Its only writable
location is the data volume (`wemailit-data` in `compose.yaml`, mounted at
`/var/lib/wemailit`). Back it up together with a dump of the PostgreSQL database from
the same time and the master key: see [Data and Backups](sign-in.md#data-and-backups).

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
