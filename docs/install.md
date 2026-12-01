# Install

> WeMailIt is in early development. Both options below build from source. Each release
> also has a ready-made web client image and Windows desktop app: see
> [Releases](releases.md).

## Web Client (Docker)

Requirements: Docker with Compose v2 (BuildKit is on by default).

`compose.yaml` runs two containers: `wemailit` (the server and web UI) and `db`
(PostgreSQL 18, `postgres:18-alpine`), which holds WeMailIt's data. Upgrading an
installation that still keeps its data in `server.db` and `mail.db`? Follow
[Upgrading To PostgreSQL](#upgrading-to-postgresql) instead.

```sh
git clone https://git.wehostit.org/wehostit_public/wemailit.git
cd wemailit
# The database password, made once, kept in this file only (see Database below).
mkdir -p secrets && chmod 700 secrets
openssl rand -hex 32 > secrets/db_password && chmod 644 secrets/db_password
docker compose up -d --build
```

Without `openssl`, `head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' >
secrets/db_password` makes the same kind of password. Never print the file or paste it
anywhere; `secrets/` is ignored by Git and by the image build.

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
| `WEMAILIT_DATA_DIR` | `/var/lib/wemailit` | Generated master key, the mail database (`mail.db`) until the mail engine moves to PostgreSQL, and renamed old files after an upgrade (a volume) |
| `WEMAILIT_DATABASE_URL`, `WEMAILIT_DATABASE_PASSWORD_FILE`, `WEMAILIT_DATABASE_SCHEMA` | unset (required), unset, `server` | The PostgreSQL 18 database. `compose.yaml` sets the first two for its `db` service. See [Database](#database). |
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
audit log) in PostgreSQL 18, in the schema `server`. The mail engine's data (each
person's synced mail) moves into the same database, schema `mail`, with the same
settings; until the version that does this, it stays in `mail.db` in the data volume.
PostgreSQL is the only database engine of the server: there is no SQLite fallback.

**With the shipped `compose.yaml`** there is nothing to set up beyond the password
file (see [Web Client (Docker)](#web-client-docker)):

- The `db` service runs `postgres:18-alpine` with a database and role both named
  `wemailit`. Its data is in the named volume `wemailit-db`, mounted at
  `/var/lib/postgresql` (PostgreSQL 18 images keep their data in
  `/var/lib/postgresql/18/docker` and no longer use `/var/lib/postgresql/data`; a
  volume mounted at the old path makes the 18 image refuse to start).
- The password is read from `secrets/db_password` on the host, mounted into both
  containers as the Compose secret `/run/secrets/wemailit_db_password`. It is never in
  `compose.yaml` or in an environment variable. Compose mounts the file as it is (the
  `uid`, `gid` and `mode` options of a secret are ignored for a file), so it must be
  readable by PostgreSQL's user (UID 70) and WeMailIt's (UID 10001): mode `644` on the
  file, and `chmod 700` on `secrets/` to keep other users of the host out.
- PostgreSQL is reachable only on the internal network `wemailit-db`, which has no
  route out of the host, and is not published on any host port. To reach it for
  maintenance, use `docker compose exec db psql -U wemailit -d wemailit`.
- `wemailit` starts only when `db` answers `pg_isready` over TCP (its health check).
  If the database is down later, requests that need it fail until it is back; the
  server reconnects by itself.
- The connection uses `sslmode=disable`: no TLS between the two containers. The
  password is never sent (PostgreSQL 18 checks it with SCRAM-SHA-256), but the data
  itself crosses the `wemailit-db` network unencrypted. That network exists only
  inside this host's Docker, and only these two containers are on it; reading it takes
  control of this host's Docker, which gives the volumes anyway. Do not attach other
  containers to
  `wemailit-db`. Because `db` is a single-label Compose service name, the server does
  not warn about this; it does warn for `sslmode=disable` towards any other host.
- PostgreSQL's own role `wemailit` is the database cluster's superuser (the image makes
  `POSTGRES_USER` one). That is acceptable for a cluster that holds nothing else and is
  reached only by WeMailIt; for a shared PostgreSQL, use
  [An External PostgreSQL](#an-external-postgresql) with a role that is not a superuser.

The database is created on the first start with an empty `wemailit-db` volume: UTF-8,
with the built-in `C.UTF-8` locale. The password file is read only then.

##### Changing The Database Password

Changing `secrets/db_password` alone does not change the password: PostgreSQL keeps the
one it was created with, and WeMailIt would then fail to connect. Change both, without
printing the new password:

```sh
openssl rand -hex 32 > secrets/db_password.new && chmod 644 secrets/db_password.new
printf "ALTER ROLE wemailit PASSWORD '%s';\n" "$(cat secrets/db_password.new)" \
  | docker compose exec -T db psql -X -q -v ON_ERROR_STOP=1 -U wemailit -d wemailit \
  && mv secrets/db_password.new secrets/db_password \
  && docker compose up -d --force-recreate wemailit
```

`printf` is built into the shell, so the password goes to `psql` on its standard input
and does not appear in the process list or the shell history (a hex password has no
quote that could break the statement). If the `psql` line fails, the old password
still applies and nothing else changed: delete `secrets/db_password.new` and try
again. The `db` container keeps running throughout; it reads the file only when a new
database is created.

##### An External PostgreSQL

To use a PostgreSQL 18 you already run instead of the `db` service, remove the `db`
service, the `depends_on` of `wemailit`, the `wemailit-db` network (also from the
`networks` of `wemailit`) and the `wemailit-db` volume from your copy of
`compose.yaml`, and point the server at your
database:

| Variable | Meaning |
|---|---|
| `WEMAILIT_DATABASE_URL` | `postgres://user@host:5432/database`. TLS with the server's certificate checked (`sslmode=verify-full`) is the default; `sslmode=require` encrypts without checking the certificate; `sslmode=disable` sends all data in plain text (and the password too, if the database asks for it in plain text instead of SCRAM) and is only for a private network such as the Compose network (the server warns otherwise). Other parameters: `sslrootcert` (a PEM file of the certificate authority to trust instead of the system's; needs `verify-full`), `application_name`, `connect_timeout` (seconds, default 10). |
| `WEMAILIT_DATABASE_PASSWORD_FILE` | A file holding the database password (a Docker or Compose secret). Preferred: a password inside the URL is accepted but warned about. |
| `WEMAILIT_DATABASE_PASSWORD` | The password itself, when no file is used. |
| `WEMAILIT_DATABASE_SCHEMA` | The schema for the server's data, default `server`. Not `public` or `information_schema`. |

For example:

```yaml
    environment:
      WEMAILIT_DATABASE_URL: "postgres://wemailit@pg.example.com:5432/wemailit"
      WEMAILIT_DATABASE_PASSWORD_FILE: /run/secrets/wemailit_db_password
```

**Database and role.** Give WeMailIt a database of its own (or at least one no
untrusted role can connect to: advisory locks are shared by every role of the
database, and a role holding WeMailIt's lock keys makes its writes fail as busy), and a
login role of its own that is **not** a superuser. The role must own its schemas
(`server`, and `mail` once the mail engine has moved) and everything in them. Either
let it create them at first start, which needs `CREATE` on the database:

```sql
-- As a superuser or a role with CREATEROLE and CREATEDB:
CREATE ROLE wemailit LOGIN PASSWORD 'from-your-password-manager';
CREATE DATABASE wemailit OWNER wemailit
  ENCODING 'UTF8' LOCALE_PROVIDER builtin BUILTIN_LOCALE 'C.UTF-8' TEMPLATE template0;
```

or create the schemas for it and grant nothing on the database beyond `CONNECT`:

```sql
-- In an existing database:
GRANT CONNECT ON DATABASE maildb TO wemailit;
CREATE SCHEMA server AUTHORIZATION wemailit;
CREATE SCHEMA mail AUTHORIZATION wemailit;   -- for the mail engine's move
```

The server creates a schema only when it is missing. It refuses to start on a schema
that belongs to another role ("belongs to another role; the server only uses a schema
its own database user owns"), or one holding tables or functions of another role, so
that no other role can plant or read tables there. No extension is needed.

**TLS.** Keep the default, `sslmode=verify-full`: the connection is encrypted and the
database's certificate must match the host name in the URL and be signed by a
certificate authority the system trusts. For your own certificate authority, mount its
certificate into the container and name it:

```yaml
    environment:
      WEMAILIT_DATABASE_URL: "postgres://wemailit@pg.example.com:5432/wemailit?sslrootcert=/run/secrets/pg_ca.pem"
    secrets:
      - wemailit_db_password
      - pg_ca.pem
```

(with `pg_ca.pem: { file: ./secrets/pg_ca.pem }` under the top-level `secrets`, and the
file readable by UID 10001, for example mode `644`). With
TLS, WeMailIt requires SCRAM channel binding, which ties the password check to that TLS
connection: the database's certificate must be signed with RSA or ECDSA (an Ed25519
certificate cannot be bound and is refused), and the role's password must be stored as
SCRAM-SHA-256 (the default since PostgreSQL 14). `sslmode=require` encrypts but does not
check the certificate, so anyone who can intercept the connection can read it; use it
only while you set up a proper certificate. `allow`, `prefer` and `verify-ca` are not
accepted.

**No connection pooler in transaction mode.** Connect WeMailIt to PostgreSQL directly,
or through a pooler in session mode only (for example PgBouncer with
`pool_mode = session`). WeMailIt keeps settings of its own session and holds session
advisory locks (one WeMailIt server per database); a pooler in transaction or statement
mode hands the session to other clients between transactions and breaks both. (The
single-server lock arrives with the mail engine's move; the session settings apply
now.)

**Backups** of an external database are yours to make: `pg_dump -Fc` of the whole
database, together with the master key (see [Data And Backups](#data-and-backups)).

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

#### Data And Backups

WeMailIt's data is in two places:

- **The database** (volume `wemailit-db` with the shipped `compose.yaml`): people,
  settings, encrypted secrets including mailbox passwords, the audit log (schema
  `server`) and, once the mail engine has moved, each person's synced mail (schema
  `mail`).
- **The data volume** (`wemailit-data`, mounted at `/var/lib/wemailit`): the master key
  `secret.key` unless you configured one, `mail.db` until the mail engine has moved,
  and after an upgrade the old SQLite files, renamed to `*.imported-<time>`.

The `wemailit` container runs as an unprivileged user (UID 10001) with a read-only
filesystem and has a built-in health check (`wemailit-server --healthcheck`); the data
volume is its only writable location.

**Back up the database and the master key together.** The database alone cannot open
the stored secrets; anyone with both can. Keep backups as private as the server.

Back up the database while everything runs (one consistent snapshot of all schemas):

```sh
mkdir -p backup && chmod 700 backup
docker compose exec -T db pg_dump -U wemailit -d wemailit -Fc \
  > backup/wemailit-db-$(date +%F).dump
```

`-T` matters: without it the terminal mangles the binary dump. Back up the data volume
(the key, and `mail.db` until the mail engine has moved):

```sh
docker run --rm -v wemailit_wemailit-data:/data:ro -v "$PWD/backup":/backup alpine \
  tar czf /backup/wemailit-data-$(date +%F).tar.gz -C /data .
```

The volume's full name starts with the Compose project name (by default the
directory's name, `wemailit`); `docker volume ls | grep wemailit-data` shows it. Copy
`mail.db` this way only while the server is stopped (`docker compose stop wemailit`), or
see [Data and Backups](sign-in.md#data-and-backups) for a snapshot while it runs.

**Restoring the database.** This replaces what is in the database with the backup:
everything written since the backup is lost.

```sh
docker compose stop wemailit
docker compose exec -T db pg_restore -U wemailit -d wemailit --clean --if-exists \
  --single-transaction --exit-on-error < backup/wemailit-db-2026-11-30.dump
docker compose start wemailit
```

Restore the master key from the same time (or keep the one you have, if it has not
changed). `--single-transaction` means a restore that fails changes nothing.

**PostgreSQL updates.** `postgres:18-alpine` follows PostgreSQL 18's minor releases
(18.1, 18.2, ...), which need nothing but a pull and a restart: `docker compose pull db
&& docker compose up -d db`. A new **major** version (19 and later) cannot open an 18
data directory. Do not just change the image tag. Make a `pg_dump` backup as above, then
either restore it into a new, empty database of the new version (a new volume, with the
tag changed in `compose.yaml`), or run `pg_upgrade`. The 18 data stays in its own
directory (`/var/lib/postgresql/18/docker`) until you remove it. WeMailIt supports the
PostgreSQL versions its release notes name; today that is 18.

**Deleted data lingers in the database files for a while.** SQLite's `secure_delete`,
which overwrote deleted rows at once, has no PostgreSQL equivalent: replaced password
hashes and encrypted values stay in the database files and its write-ahead log until
PostgreSQL vacuums and recycles them. They are hashes or ciphertexts only, but protect
the `wemailit-db` volume and its backups like the server.

**Never remove the volumes without a backup.** `docker compose down -v` and
`docker volume rm` delete the database or the data volume for good. `docker compose
down` (without `-v`) keeps them.

#### Upgrading To PostgreSQL

Earlier versions kept the server's data in `server.db` and the mail in `mail.db`, in
the data volume. The first version with PostgreSQL brings them into the database by
itself at its first start.

> **Depends on the automatic import.** The import arrives in its own step. A version
> without it **refuses to start** while the data volume holds `server.db` and the
> database is empty ("This version cannot import it: keep running the previous
> version"): nothing is changed, and you go back to the previous image as in step 8.
> Upgrade with the release that names the import in its release notes. The import
> of `mail.db` likewise needs the mail engine's move to PostgreSQL; until then
> `mail.db` stays where it is and keeps being used.

Try it on a copy of your data first if you can (a second Compose project with a copy
of the volume); the steps are the same.

1. **Note the image you run now**, for going back:

   ```sh
   docker image tag wemailit-web:local wemailit-web:before-postgres
   ```

   (If you run a released image, note its tag instead.)

2. **Stop WeMailIt and back up the data volume.** The import never changes or deletes
   the old files, but a backup costs little:

   ```sh
   docker compose stop wemailit
   mkdir -p backup && chmod 700 backup
   docker volume ls | grep wemailit-data      # the full volume name
   docker run --rm -v wemailit_wemailit-data:/data:ro -v "$PWD/backup":/backup alpine \
     tar czf /backup/wemailit-data-before-postgres.tar.gz -C /data .
   ls -l backup/
   ```

   The archive holds `secret.key` and every stored secret: keep it private.

3. **Get the new version** (`git pull`, or the new release's tag).

4. **Make the database password file** (once):

   ```sh
   mkdir -p secrets && chmod 700 secrets
   openssl rand -hex 32 > secrets/db_password && chmod 644 secrets/db_password
   ```

   Keep your own changes to `compose.yaml` (ports, `WEMAILIT_PUBLIC_URL`,
   `WEMAILIT_TRUSTED_PROXIES`, key settings): the new file only adds the `db` service,
   the `wemailit-db` network and volume, the two `WEMAILIT_DATABASE_*` variables and the
   secret. The data volume keeps its name and mount point.

5. **Start.**

   ```sh
   docker compose up -d --build
   docker compose logs -f wemailit
   ```

   `db` starts first and creates an empty database; `wemailit` starts when it is
   ready. On this first start the server, before it listens:

   - copies `server.db` (and `mail.db`, once supported) into its schemas, table by
     table, logging its progress, and checks the row counts against the files;
   - commits only when everything matches. If anything fails, the database stays empty,
     the files stay untouched, no setup code is issued, and the server stops with the
     reason; the next start tries again from scratch;
   - after the commit, renames each file to `server.db.imported-<unix time>` (and
     `mail.db.imported-<unix time>`, with their `-wal` and `-shm` files), and logs the
     new names. **They are never deleted by WeMailIt.**

   A large `mail.db` can take minutes. The health check gives it 5 minutes before
   failures count; if `docker compose ps` shows `unhealthy` while the log still shows
   progress, wait.

6. **Check.**

   ```sh
   curl http://localhost:8080/api/v1/health
   docker compose exec wemailit ls -l /var/lib/wemailit
   docker compose exec db psql -U wemailit -d wemailit -c '\dn'
   ```

   The health answer is `{"status":"ok",...}`; the data volume shows the
   `*.imported-<time>` files and `secret.key`; the schema list shows `server` (and
   `mail`). Sign in with your existing administrator account (and two-step
   verification), open Admin and check your people, and open some mail. No setup code
   appears in the log: if one does, stop and see step 8.

7. **Back up the database** (see [Data And Backups](#data-and-backups)). Once you are
   satisfied, delete the renamed files yourself: they still hold password hashes and
   encrypted mailbox passwords.

8. **Going back.** If the new version does not work for you, go back to the previous
   image with the untouched old files. What was changed in WeMailIt since the upgrade
   (new sessions, settings, drafts saved on the server) is not in them.

   ```sh
   docker compose stop wemailit
   docker run --rm -v wemailit_wemailit-data:/data alpine sh -c \
     'cd /data && for f in *.imported-*; do mv -n "$f" "${f%.imported-*}"; done && ls -l'
   docker image tag wemailit-web:before-postgres wemailit-web:local
   git checkout <the commit or tag you ran before> -- compose.yaml
   docker compose up -d --no-build wemailit
   ```

   The `image tag` line puts the image from step 1 back under the name the old
   `compose.yaml` uses, and `--no-build` keeps Compose from building the new source
   again. The `db` container may keep
   running; the old version does not use it (`docker compose stop db` stops it). If
   the renamed files are missing, restore the archive from step 2 into the volume
   instead.

   **Before upgrading again**, the database must be empty, or the server ignores the
   old files (the import runs only into an empty database, and only once). Back up
   the database first, then, with `wemailit` stopped:

   ```sh
   docker compose exec -T db pg_dump -U wemailit -d wemailit -Fc > backup/before-retry.dump
   docker compose exec db psql -U wemailit -d wemailit \
     -c 'DROP SCHEMA IF EXISTS server CASCADE' -c 'DROP SCHEMA IF EXISTS mail CASCADE'
   ```

   **This deletes everything in the database**; your SQLite files are not touched.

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
