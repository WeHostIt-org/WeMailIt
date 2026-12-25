# Install

> WeMailIt is in early development. Both options below build from source. Each release
> also has a ready-made web client image and Windows desktop app: see
> [Releases](releases.md).

## Web Client (Docker)

Requirements: Docker with Compose v2 (BuildKit is on by default).

`compose.yaml` runs two containers: `wemailit` (the server and web UI) and `db`
(PostgreSQL 18, `postgres:18-alpine`), which holds WeMailIt's data. Upgrading an
installation that still keeps its data in `server.db` and `mail.db`? Follow
[Upgrading A Docker Install To PostgreSQL](#upgrading-a-docker-install-to-postgresql)
instead.

First make two random passwords, each in a file of its own under `secrets/`, once:
`db_password` (WeMailIt's database role) and `pg_admin_password` (PostgreSQL's
superuser, needed by nobody day to day). Never print them or paste them anywhere;
`secrets/` is ignored by Git and by the image build.

On Linux (or macOS):

```sh
git clone https://git.wehostit.org/wehostit_public/wemailit.git
cd wemailit
mkdir -p secrets && chmod 700 secrets
openssl rand -hex 32 > secrets/db_password
openssl rand -hex 32 > secrets/pg_admin_password
chmod 644 secrets/db_password secrets/pg_admin_password
docker compose up -d --build
```

Without `openssl`, `head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' > file` makes
the same kind of password.

On Windows with Docker Desktop, in Windows PowerShell (5.1 or later), in the
`wemailit` folder:

```powershell
New-Item -ItemType Directory -Force secrets | Out-Null
foreach ($name in 'db_password', 'pg_admin_password') {
  $bytes = New-Object byte[] 32
  [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
  $hex = -join ($bytes | ForEach-Object { $_.ToString('x2') })
  [IO.File]::WriteAllText((Join-Path $PWD "secrets\$name"), $hex)
}
docker compose up -d --build
```

Do **not** make these files with `>` or `Out-File` in PowerShell: Windows PowerShell
writes UTF-16 with a byte order mark, and PowerShell 7 ends the line with CR LF, which
PostgreSQL would keep as part of its superuser's password and WeMailIt cannot read at
all (UTF-16). `WriteAllText` writes plain UTF-8 without a line end. Files on a Windows
drive are readable inside Docker Desktop's containers as they are; `chmod` is not
needed there.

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
   Saving a new key, and turning changes on, ask **Confirm It Is You** when you signed in
   more than 8 hours ago (see [Confirm It Is You](sign-in.md#confirm-it-is-you)).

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
page: **Overview** lists it, and **Open Mailcow Admin Page** at the top opens it.

**Finding your way.** The headline says how many things need a look, and beside it a small
picture shows whether Mailcow answers, whether changes are allowed and how many mailboxes
there are. One line under it says what WeMailIt may do now (changes
allowed, view only, a read-only key, a refused key or a recovery session), with the
button to change it. **Connection**, beside **Refresh**, opens the address, the API key and
the switch for changes. The tabs also move with the Left and Right arrows, Home and End.
**Mailboxes** lists every mailbox with its person, storage, last sign-in and state, and
**Needs Attention** beside it. Choose a mailbox to open it in the list's place: **Back To
Mailboxes** returns to the list as you left it.

- **Nothing is ever deleted from WeMailIt.** Mailboxes, domains, aliases, app passwords
  and mail are deleted only in Mailcow's own admin page. Use **Turn Off** instead: the
  mail is kept.
- Everyday changes do not ask **Confirm It Is You**. Reset Password, making an app password
  (or turning one on) and Link To Me do, when you signed in more than 8 hours ago. Every change and every
  failed attempt is listed under **Changes** and in the audit log (`mailcow.*`), never
  with a password or key. A recovery sign-in can look but change only two things:
  **Reset Password** and **Withdraw Link**, only for the mailbox of a WeMailIt person
  who is not an administrator (an administrator can always recover another person's
  account), after Confirm It Is You and never for your own mailbox
  or a mail account linked to you. See [Recovery Sign-In](sign-in.md#recovery-sign-in).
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
- **Link To Me** opens a mailbox in your own WeMailIt without its password: see
  [Link To Me](#link-to-me).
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

#### Link To Me

An administrator can open a mailbox, for example a shared one such as `info@`, in their
own WeMailIt without knowing its password. Open the mailbox under **Mailboxes** and press
**Link To Me** in the section **Your Access**. WeMailIt then makes an app password for the
mailbox in Mailcow, checks that the mail server accepts it and adds the mailbox to your
mail. The app password is stored encrypted, like every mailbox password; nobody sees it,
you included.

- **Who.** Administrators only, for themselves, with a read-write key and changes allowed,
  never from a recovery sign-in. It asks **Confirm It Is You** when you signed in more than
  8 hours ago; one confirmation is enough for several mailboxes. Unlinking never asks.
- **A person's mailbox.** When the mailbox belongs to a WeMailIt person, you must tick
  **I am allowed to open this mailbox**. That person sees your name and the date under
  Settings → Mail Accounts for as long as you have access.
- **What it allows.** Reading, sending, filters, calendars and contacts (IMAP, SMTP, Sieve
  and DAV), not POP3 or ActiveSync. In Mailcow the app password is named "WeMailIt:", your
  name and the date and time.
- **Where you find them.** The mailbox list tags them **Linked To You** and has a filter for
  them; Settings → Mail Accounts lists them apart from your own mailbox. You can link
  several.
- **Refused** for your own mailbox (link that with its password, see
  [Linking Your Own Mailbox](sign-in.md#linking-your-own-mailbox)), for one whose sign-in is
  blocked or that has IMAP off, and when the Mail Server set in WeMailIt is not this Mailcow.
- **When it fails**, nothing is kept: WeMailIt turns the app password off again. If Mailcow's
  answer was lost, WeMailIt looks for the app password by its name a few minutes later, or at
  your next try, and turns it off. The link is made only if you are still signed in and an
  administrator when it finishes. Should the server stop in the middle, the mailbox stays
  hidden and its app password is turned off after the next start.
- **Unlink** (in Your Access or in Mail Accounts) hides the mailbox, erases WeMailIt's copy
  of the app password and turns it off in Mailcow. It works even with changes off or while
  Mailcow does not answer; the app password then stays on in Mailcow, though nobody has it,
  and WeMailIt turns it off by itself once changes are allowed and Mailcow answers. No mail
  is deleted, and linking again shows the downloaded mail again. Turned-off app passwords
  stay listed in Mailcow; delete them there if you like.
- **The Link Stopped Working** appears when the mail server refused the app password at a
  Sync you pressed, for example because somebody turned it off in Mailcow. **Link Again**
  makes a new one.
- **Links end with the role.** Blocking an administrator, or making them a user, takes their
  linked mailboxes away at once and turns the app passwords off.
- **Only WeMailIt's own app passwords.** WeMailIt turns an app password off only in the Mailcow
  it was made in, and only while it still has the name WeMailIt gave it. If you rename one,
  turn it off in Mailcow yourself.
- Every link, refused or failed link and unlink is listed under **Changes** and in the audit log
  (`mailcow.mailbox.linked_to_me`, `mailcow.mailbox.unlinked_from_me`; app passwords turned
  off, or that could not be: `mailcow.app_password.turned_off`).
- Web client only for now: linked desktop apps do not get these mailboxes.

#### Shared Mailboxes

Several people can use one mailbox, such as `support@`, without knowing its password. An
administrator picks the people under **Administration → Shared Mailboxes**; each of them
then adds it under Settings → Mail Accounts with **Add Another Mailbox** and one press.
There is no limit on how many mailboxes a person is given: these do not count against
`WEMAILIT_MAIL_MAX_ACCOUNTS_PER_USER` when they are added.

- **Share A Mailbox** takes the address of a mailbox on your Mailcow and the people who may
  open it. It needs the Mailcow connection with a read-write key and changes allowed. Giving
  somebody the mailbox asks **Confirm It Is You** when you signed in more than 8 hours ago;
  taking people off or stopping sharing does not. Every change is written to the audit log, and is refused from a
  recovery sign-in. Administrators pick themselves too if they want the mailbox.
- **Only mailboxes that are nobody's own.** A person's WeMailIt address, or a mailbox
  somebody linked with its password, is refused. To open one of those, use
  [Link To Me](#link-to-me).
- **Each person has their own link.** WeMailIt makes a separate app password in Mailcow for
  each person, stores it encrypted and never shows it. **Unlink** affects only the person who
  presses it, and they can add the mailbox again while they are on the list.
- **What is shared.** Everything on the mail server: reading, moving, deleting and snoozing
  change the mailbox for everyone. Signatures, templates and scheduled mail stay each
  person's own, and WeMailIt keeps one downloaded copy per person.
- **Who sees whom.** People who added a mailbox see the names of the others who added it.
  Administrators see everyone who was picked.
- **Taking somebody off the list**, **Stop Sharing** and Block Person end access at once,
  also while Mailcow does not answer. The app password is then turned off in Mailcow, as with
  Link To Me. No mail is deleted. **Filters and forwards stay on**, whoever set them up,
  because they belong to the mailbox on the mail server: check its Filters after taking
  somebody off, or before you stop sharing. The audit log names the person and the mailbox
  for every forward (`mail.filter_forward_added`).
- **Another Mailcow.** After WeMailIt is connected to another Mailcow, nobody can add a
  mailbox that was shared on the old one. Stop Sharing it, then share it again. If you delete
  a shared mailbox in Mailcow and make a new one with the same address, stop sharing the old
  one first: the list belongs to the address.
- **Not Connected** appears when the mail server no longer accepts the app password, for
  example because it was deleted in Mailcow. Mail already downloaded can still be read, and
  **Connect Again** makes a new one. Changing the mailbox's own password changes nothing.
- **If the mailbox becomes somebody's own later**, the links there are keep working, that
  person sees who can open it, and nobody new can add it.
- In the audit log: `mailcow.shared_mailbox.shared`, `.people_changed`, `.stopped`, `.added`
  and `.unlinked`.
- Web client only for now: linked desktop apps do not get these mailboxes.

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
| `WEMAILIT_DATA_DIR` | `/var/lib/wemailit` | Generated master key, and the old `server.db` and `mail.db` of an earlier version until they are imported (a volume) |
| `WEMAILIT_DATABASE_URL`, `WEMAILIT_DATABASE_PASSWORD_FILE`, `WEMAILIT_DATABASE_SCHEMA`, `WEMAILIT_DATABASE_MAIL_SCHEMA` | unset (required), unset, `server`, `mail` | The PostgreSQL 18 database. `compose.yaml` sets the first two for its `db` service. See [Database](#database). |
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
person's mailboxes, synced mail, cached messages, contacts and calendars) is in the
same database, in the schema `mail`: same server, same role, same password and TLS
settings, over connections of its own. The two schemas are always different; the
server refuses to start when both are set to the same name. Only one WeMailIt server
may use a mail schema at a time: a second one is refused at start ("only one server
may use it at a time"). PostgreSQL is the only database engine of the server: there
is no SQLite fallback.

**An old `mail.db`.** Earlier versions kept the mail in `mail.db` in the data volume.
When the data volume holds `mail.db` and the schema `mail` is still empty, the server
imports it at start, after `server.db`, before it serves anything (see
[The Old Mail Store](#the-old-mail-store-maildb)). When the schema `mail` already holds
a mail store that was not imported from it (this version has run before without the
file), the server starts and logs one warning that the file is ignored. It still holds
cached mail: keep it where only the server's administrators can read it, and remove it
yourself once you no longer need it.

**With the shipped `compose.yaml`** there is nothing to set up beyond the two password
files (see [Web Client (Docker)](#web-client-docker)):

- The `db` service runs `postgres:18-alpine`. Its data is in the named volume
  `wemailit-db`, mounted at `/var/lib/postgresql` (PostgreSQL 18 images keep their data
  in `/var/lib/postgresql/18/docker` and no longer use `/var/lib/postgresql/data`; a
  volume mounted at the old path makes the 18 image refuse to start).
- **Two roles.** The cluster's superuser is `postgres`, with the password from
  `secrets/pg_admin_password`; only the `db` container gets that file, and nothing
  needs it day to day. WeMailIt connects as `wemailit`, an ordinary role (not a
  superuser, cannot create roles or databases) with the password from
  `secrets/db_password`. It owns the database `wemailit` and nothing else: that lets
  it create its schemas there (`server` and `mail`) and own everything in them, which
  is all the server needs.
- **The init script.** `scripts/postgres-init/10-wemailit.sh`, mounted read-only into
  the `db` container's `/docker-entrypoint-initdb.d`, creates the role `wemailit` and
  the database `wemailit` (UTF-8, built-in `C.UTF-8` locale, no access for other roles).
  The image runs it **only on the first start with an empty `wemailit-db` volume**,
  while it creates the database cluster; on a volume that holds a database it is never
  run, and changing it changes nothing. It reads the password from the secret file
  itself and turns statement logging off first, so the password is neither printed nor
  logged. If that first start fails (for example a missing password file), the new
  volume is left half made: fix the cause, then remove that volume, which holds no data
  yet, with `docker compose down` and `docker volume rm <project>_wemailit-db`, and
  start again. Never do this to a volume that has been in use.
- **The password files** are mounted as Compose secrets at
  `/run/secrets/wemailit_db_password` (both containers) and
  `/run/secrets/wemailit_pg_admin_password` (`db` only). They are never in
  `compose.yaml` or in the containers' configuration (`docker inspect`). The
  PostgreSQL image does put the superuser's password into the environment of its own
  processes inside `db` while it starts. Compose mounts each file as it is (the `uid`,
  `gid` and `mode` options of a secret are ignored for a file), so on Linux
  `db_password` must be readable by WeMailIt's user (UID 10001) and PostgreSQL's (UID
  70): mode `644` on the files, and `chmod 700` on `secrets/` to keep other users of
  the host out. On a host with SELinux enforcing (Fedora, RHEL), also label them:
  `chcon -t container_file_t secrets/*`.
- PostgreSQL is reachable only on the internal network `wemailit-db`, which has no
  route out of the host, and is not published on any host port. For maintenance,
  `docker compose exec db psql -U postgres -d wemailit` (local connections inside the
  container need no password).
- `wemailit` starts only when `db` answers `pg_isready` over TCP (its health check).
  If the database is down later, requests that need it fail until it is back; the
  server reconnects by itself. After a reboot Docker restarts both containers without
  that ordering: the server may stop once with "connection refused" and is restarted
  by `restart: unless-stopped` within about a minute.
- The connection uses `sslmode=disable`: no TLS between the two containers. The
  password is never sent (PostgreSQL 18 checks it with SCRAM-SHA-256), but the data
  itself crosses the `wemailit-db` network unencrypted. That network exists only
  inside this host's Docker, and only these two containers are on it; reading it takes
  control of this host's Docker, which gives the volumes anyway. Do not attach other
  containers to `wemailit-db`. Because `db` is a single-label Compose service name, the
  server does not warn about this; it does warn for `sslmode=disable` towards any other
  host.
- `postgres:18-alpine` is used by its tag, so `docker compose pull` brings PostgreSQL
  18's minor releases. To pin an exact image, use `postgres:18-alpine@sha256:<digest>`
  (from `docker image inspect --format '{{index .RepoDigests 0}}' postgres:18-alpine`).

##### Changing The Database Password

Changing `secrets/db_password` alone does not change the password: PostgreSQL keeps the
one it was created with, and WeMailIt would then fail to connect. The steps below make
a new password file, give it to PostgreSQL with
`scripts/postgres-admin/set-wemailit-password.sql` (which reads the file itself inside
the container and turns statement logging off, so the password appears in no log,
process list or shell history), and only when that worked put the new file in place
and restart WeMailIt. If the `psql` step fails, nothing changed.

Linux:

```sh
openssl rand -hex 32 > secrets/db_password.new
docker compose cp secrets/db_password.new db:/tmp/wemailit-new-password
docker compose cp scripts/postgres-admin/set-wemailit-password.sql db:/tmp/set-wemailit-password.sql
docker compose exec -T db psql -X -q -v ON_ERROR_STOP=1 -U postgres -d postgres \
    -f /tmp/set-wemailit-password.sql \
  && mv secrets/db_password.new secrets/db_password && chmod 644 secrets/db_password \
  && docker compose up -d --force-recreate --no-deps wemailit
docker compose exec -T db rm -f /tmp/wemailit-new-password /tmp/set-wemailit-password.sql
```

Windows PowerShell:

```powershell
$bytes = New-Object byte[] 32
[Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
[IO.File]::WriteAllText((Join-Path $PWD 'secrets\db_password.new'), (-join ($bytes | ForEach-Object { $_.ToString('x2') })))
docker compose cp secrets\db_password.new db:/tmp/wemailit-new-password
docker compose cp scripts\postgres-admin\set-wemailit-password.sql db:/tmp/set-wemailit-password.sql
docker compose exec -T db psql -X -q -v ON_ERROR_STOP=1 -U postgres -d postgres -f /tmp/set-wemailit-password.sql
if ($LASTEXITCODE -eq 0) {
  Move-Item -Force secrets\db_password.new secrets\db_password
  docker compose up -d --force-recreate --no-deps wemailit
} else { 'Nothing changed.' }
docker compose exec -T db rm -f /tmp/wemailit-new-password /tmp/set-wemailit-password.sql
```

The `db` container keeps running throughout (`--no-deps`); it reads the password files
only when a new database is created. The superuser's password is changed the same way
with `ALTER ROLE postgres` if you ever need it.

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
| `WEMAILIT_DATABASE_MAIL_SCHEMA` | The schema for the mail engine's data, default `mail`, in the same database with the same settings. The same rules as above, and never the same name as `WEMAILIT_DATABASE_SCHEMA`. |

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
(`server` and `mail`) and everything in them. Either
let it create them at first start, which needs `CREATE` on the database:

```sql
-- In psql, as a superuser:
CREATE ROLE wemailit LOGIN;
\password wemailit
CREATE DATABASE wemailit OWNER wemailit
  ENCODING 'UTF8' LOCALE_PROVIDER builtin BUILTIN_LOCALE 'C.UTF-8' TEMPLATE template0;
REVOKE ALL ON DATABASE wemailit FROM PUBLIC;
```

`\password` asks for the password and sends only its SCRAM hash, so it lands in neither
the psql history nor the server log (a `PASSWORD '...'` in the statement would). Not a
superuser but a role with `CREATEROLE` and `CREATEDB`? Since PostgreSQL 16 it can give
a database to another role only if it may act as that role: run
`GRANT wemailit TO CURRENT_USER;` before `CREATE DATABASE`.

Or create the schemas for it and grant nothing on the database beyond `CONNECT`:

```sql
-- In an existing database:
GRANT CONNECT ON DATABASE maildb TO wemailit;
CREATE SCHEMA server AUTHORIZATION wemailit;
CREATE SCHEMA mail AUTHORIZATION wemailit;   -- for the mail engine's data
```

The server creates a schema only when it is missing. It refuses to start on a schema
that belongs to another role ("belongs to another role; the server only uses a schema
its own database user owns"), or one holding tables or functions of another role, so
that no other role can plant or read tables there. No extension is needed.

The database must use the UTF8 encoding (the default of the official images and of most
installations); the server refuses another one at connect and says so. The server's own
data and the mail store each need a schema of their own: the server refuses a schema that
holds the mail store's data.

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
mode hands the session to other clients between transactions and breaks both.

**Backups** of an external database are yours to make: `pg_dump -Fc` of the whole
database, together with the master key (see [Data And Backups](#data-and-backups)).

The shipped Compose database follows the same rules: `scripts/postgres-init/10-wemailit.sh`
makes the first form above (an ordinary role owning its database).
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
changes while it is being read, but **it cannot tell an old server that is still
running and idle: such a server keeps writing to the old file after the import, and
those changes never reach PostgreSQL.** (Asking SQLite whether another program holds
the file would mean opening the original for writing, which the import never does.)

The import reads only a copy, in a directory of its own inside the data directory
(`import-tmp-server-<schema>-<random>`, made new by each run; owner-only on Linux; on
Windows it has the data directory's permissions, so make sure only administrators can
read the data directory). Before copying, it checks that the data directory has room
for twice the old files plus 64 MiB (the copy and SQLite's work on it) and otherwise
refuses with the amount needed; on Windows the free space is not checked first, and a
full disk fails the import cleanly. The copy is removed when the import ends, and again
at every start if a crash left it (also one an earlier version left in `import-tmp`);
if it cannot be removed, every start warns until you delete it. Other servers starting
on the same schema meanwhile wait (the log says `another WeMailIt server is importing`
every 30 seconds) and then start on the imported data. If the connection that holds
this wait's lock is lost while the file is copied and checked (a firewall or a pooler
closing idle connections), the import stops before it writes anything, says so, and the
next start tries again.

`server.db` and its side files must be plain files. A link, a directory or a file with
a second name (a hard link) at that name stops the start, even after an import: move it
away, or put the file itself there.

**Afterwards**, the old file is renamed in the same directory, never deleted:

```text
/var/lib/wemailit/server.db.imported-20261130T120000Z
```

(the time is when that start began, in UTC, so `server.db` and `mail.db` imported in one
start carry the same time; `-journal`, `-wal` or `-shm` files next to it are renamed
the same way, for example `server.db.imported-20261130T120000Z-journal`). A
file is never replaced: if the new name is taken by another file, both are left as they
are and the log says so. Where the file system has no hard links (FAT, exFAT, some
network shares), the file is renamed in place after checking that the new name is free.
The start-up log names the renamed file at every start, and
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
SQLite busy for more than 2 minutes is refused as damaged or crafted (on a very slow
disk, raise that time with `WEMAILIT_IMPORT_SQLITE_MINUTES`, see
[Both Files, Or One](#both-files-or-one)). If the connection
to PostgreSQL is lost during the final commit, the message says the import may or may
not have been saved: start again, and the server finishes it or imports anew.

**Going back** to the previous version after a successful import: stop WeMailIt, then
rename the old file and **each side file that is there** back, together. A `-journal`
file is SQLite's record of a change the old server had not finished; without it next to
`server.db`, SQLite cannot undo that change and the old server may open a damaged file.
A `-wal` file holds changes not yet written into `server.db`; without it they are lost.
The `-shm` file is only an index SQLite makes again: delete it. Rename the files of
**one** import only: if files of two imports of the same file are there (two times),
a side file of one next to the other's main file would make SQLite apply a foreign
journal. The commands below take your file and the time of its import, stop without
renaming anything when a file of another import is there or when a name they would
use is taken, and never replace a file (`mv -n` and `Rename-Item` refuse to; the
check after `mv -n` says so if it did not move):

```sh
cd /var/lib/wemailit
x=server.db t=20261130T120000Z   # your file, and the time in its imported name
(
  for f in "$x".imported-*; do
    case "$f" in "$x.imported-$t"*|"$x.imported-*") ;; *) echo "$f is from another import: move it away first; nothing was renamed"; exit 1 ;; esac
  done
  for s in '' -journal -wal -shm; do
    if [ -e "$x$s" ]; then echo "$x$s exists: move it away first; nothing was renamed"; exit 1; fi
  done
  for s in '' -journal -wal; do
    f="$x.imported-$t$s"
    if [ -e "$f" ]; then
      mv -n -- "$f" "$x$s"
      if [ -e "$f" ]; then echo "could not rename $f"; exit 1; fi
    fi
  done
  rm -f -- "$x.imported-$t-shm"
  ls -l "$x"*
)
```

```powershell
Set-Location C:\ProgramData\WeMailIt   # your data directory
$x = 'server.db'; $t = '20261130T120000Z'   # your file, and the time in its imported name
& {
  $other = @(Get-ChildItem -Name -Filter "$x.imported-*" | Where-Object { -not $_.StartsWith("$x.imported-$t") })
  if ($other.Count) { throw "$($other -join ', ') is from another import: move it away first; nothing was renamed" }
  foreach ($s in '', '-journal', '-wal', '-shm') {
    if (Test-Path -LiteralPath "$x$s") { throw "$x$s exists: move it away first; nothing was renamed" }
  }
  foreach ($s in '', '-journal', '-wal') {
    $f = "$x.imported-$t$s"
    if (Test-Path -LiteralPath $f) { Rename-Item -LiteralPath $f -NewName "$x$s" -ErrorAction Stop }
  }
  Remove-Item -LiteralPath "$x.imported-$t-shm" -ErrorAction SilentlyContinue
  Get-ChildItem -Filter "$x*"
}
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

##### The Old Mail Store (`mail.db`)

The mail engine of earlier versions kept each person's mail accounts, folders, synced
mail, cached messages, saved drafts, contacts, calendars, reminders and Recently Deleted
in `mail.db`, in the same data directory. When this version starts and finds `mail.db`
there while the schema `mail` holds no mail store yet, it carries all of it over,
before the mail engine opens and before it serves anything. It runs right after the
import of `server.db`, so one start can import both. The start-up log says
`importing the old mail store into PostgreSQL`, one line per table with its row count,
`wrote the search index of the imported mail`, then
`imported the old mail store into PostgreSQL and checked every row`. Every row is read
back and compared before anything is kept. Nothing is downloaded from the mail server
again, and the ids stay, so links and open pages keep working.

**How long, and how much room.** `mail.db` holds cached messages, so it can be large.
The import copies the file once, reads the copy and writes everything into PostgreSQL:
seconds for a small store, minutes for gigabytes. At least every 30 seconds the log says
what it is doing (`still importing the old mail store`, with the step, the table and the
rows so far; never a value), so a long start never looks hung. **Room on two disks:**
the data directory needs about twice the size of `mail.db` and its `-wal` file plus
64 MiB for as long as the import runs (the copy, and SQLite's work on it; checked before
the copy on Linux, refused with the amount needed), and **the disk of the PostgreSQL
database needs about as much again** for the imported mail and its search index. The
import holds one batch of rows (a few MiB, or one large message) in memory at a time.

**What changes on the way**, exactly as the PostgreSQL store itself writes new data:

- the search index is not copied (it is SQLite's own); every message's search document
  is written anew from the stored mail, so search finds the same messages;
- a NUL character (U+0000), which PostgreSQL cannot store, becomes U+FFFD (the mark
  for a damaged character), in plain text and inside the stored JSON;
- a `Message-ID` or a reference longer than 2000 bytes is cut to its first 2000 bytes
  (as the store does with new mail; such ids are never real);
- each calendar's and address book's item count and size are counted again from its
  items.

Everything said above for `server.db` holds for `mail.db` too: stop the old server
first (**an old server still running and idle cannot be detected**); the import reads
only a copy, here in `import-tmp-mail-<schema>-<random>` inside the data directory;
`mail.db` and its side files must be plain files (checked before the `server.db`
import, so a link there stops the start before anything is imported); other servers
starting on
the same schema wait; afterwards the old file is renamed to
`mail.db.imported-<UTC time>` with its side files and never deleted, and the start-up
log names it at every start and warns from 30 days after the import on. It holds cached
mail of every mailbox: once the new version has run well, delete it (with its side
files), or move it where only administrators can read it.

The limits are generous, for stores of any real size, and bounded, so a damaged or
crafted file cannot keep the server busy for ever: a file of up to 256 GiB, one value
of up to 256 MiB for a cached message (16 MiB for a message's search text or a calendar
event, 4 MiB for a subject or an address list, 1 MiB for any other text), ids up to
2^62, and SQLite's checks and
the old file's own upgrade steps may take 10 minutes plus 1 minute per GiB of the file,
at most 6 hours. A file beyond them, or one that is not what an old WeMailIt made
(views, triggers or virtual tables other than its own search index, the index's tables
not exactly as SQLite made them, or a `-journal` file naming another file for SQLite to
delete), is refused as damaged or crafted. The search index itself is never read.
(On a very slow disk, raise the 10 minutes with `WEMAILIT_IMPORT_SQLITE_MINUTES`, see
[Both Files, Or One](#both-files-or-one).)

One more refusal is not damage: a folder path, a calendar's or address book's address
(`href`), a contact's email address or name, or another indexed value longer than
2000 bytes. PostgreSQL keeps such a
value in an index entry, which holds about 2700 bytes at most, so it cannot be stored;
earlier versions kept addresses of calendar and address book items up to 4096 bytes and
folder paths of any length. This version leaves such folders and items out on both
back ends. The import names the table, the column and the row (never the value) and
nothing is imported. To go on, with WeMailIt stopped and on a backup copy of
`mail.db`, delete that row with the `sqlite3` tool, for example
`sqlite3 mail.db "PRAGMA foreign_keys = ON; DELETE FROM folders WHERE rowid = 2"`
(what belongs to it goes too; what the mail server still has comes back at the next
sync), then start again; or move `mail.db` away to start without what it holds.

**If the import fails**, nothing is changed in the mail store: the schema `mail` stays
empty and `mail.db` keeps its name and contents. The import of `server.db`, if it ran
in the same start, is kept. The server refuses to start with a message saying why (a
table, column and row number, never a value): it does not start without its mail,
because it would show empty mailboxes and lose what only the file holds (saved drafts
that were not sent, Recently Deleted, dismissed reminders). Fix the cause and start
again. To go back to the previous version until then, first give an old `server.db`
that this start imported its name back (see **Going back** above): the previous version
needs both files.

**Going back** after a successful import: stop WeMailIt, then rename `mail.db` and each
side file that is there back, together, with the commands under **Going back** above
for `server.db`, with `x=mail.db` (PowerShell: `$x = 'mail.db'`) and the time in its
imported name. Going back to a version without PostgreSQL needs both files back, so
run them for both.

What changed in the mail store since the import exists only in PostgreSQL. Mail,
contacts and calendars live on the mail server, so the previous version syncs them
again; what WeMailIt alone kept (drafts not yet saved on the mail server, Recently
Deleted, dismissed reminders, sent messages kept here) since the import is not in the
old file.

To start this version again after going back, choose one of the two copies first:

- **keep the mail store in PostgreSQL**: move `mail.db` (and its side files) out of
  the data directory; or
- **use the file**: empty the mail schema (`DROP SCHEMA mail CASCADE;` as the database
  owner, after a backup); it also holds the record of the import, so the server then
  imports the file again.

If you do neither, the server refuses to start with a message naming both, and changes
nothing. The same happens when a different `mail.db` (a restored backup) is put there
after an import.

##### Both Files, Or One

An earlier version always had both `server.db` and `mail.db`, and the first start
imports both. **When only one of them is in the data directory** and the stores of
both are still empty, the server refuses to start before either import and changes
nothing: importing one alone would set the other store up empty, and the missing file
could then never be imported (a store in use ignores an old file). The message names
the missing file. Copy it (with any `-journal`, `-wal` and `-shm` file beside it) into
the data directory and start again.

If the old installation really had no such file, say so with
`WEMAILIT_IMPORT_WITHOUT`, set to the file that does not exist:

| Variable | Default | Meaning |
|---|---|---|
| `WEMAILIT_IMPORT_WITHOUT` | unset | `mail.db` or `server.db`: that old file really does not exist, so the other is imported alone. Refused when the named file is there. |
| `WEMAILIT_IMPORT_SQLITE_MINUTES` | unset | The base of SQLite's time budget for opening and checking an old file, in minutes (1–1440), for both imports. Unset: 2 for `server.db`, 10 plus 1 per GiB (at most 6 hours) for `mail.db`. Raise it only for a slow disk; it bounds what a damaged file can make the server do. |

- `WEMAILIT_IMPORT_WITHOUT=mail.db` with only `server.db`: the server's data is
  imported and the mail store starts empty; every mailbox syncs again.
- `WEMAILIT_IMPORT_WITHOUT=server.db` with only `mail.db`: the mail is imported, but
  there are no people. The log says so in a warning
  (`WEMAILIT_IMPORT_WITHOUT=server.db: importing the old mail.db alone. There is no old
  server.db, so WeMailIt has no people: First Time Setup will be offered`), and the
  setup code follows in the log as on any first start. The imported mail belongs to no
  one until people are set up again.

Once a store is in use (imported, or set up by an earlier start), the check no longer
applies, and the variable can be removed. A second start after a failed `mail.db`
import, with `server.db` already imported, is not refused.

#### Mail Limits

The server syncs each person's mail with the mail server (see [Mail sync](mail-sync.md)).
These limits protect the server from heavy use and from misbehaving mail servers; the
defaults suit most installations. A value outside the allowed range stops the server at
start with a message naming the variable.

| Variable | Default | Meaning |
|---|---|---|
| `WEMAILIT_MAIL_MAX_ACCOUNTS_PER_USER` | `20` | Mail accounts one person may have (shared mailboxes an administrator gives them are not limited) |
| `WEMAILIT_MAIL_MAX_MESSAGES_PER_ACCOUNT` | `250000` | Messages stored per mail account |
| `WEMAILIT_MAIL_MAX_CONNECTIONS` | `64` | Mail server connections open at once, whole server (1–10000) |
| `WEMAILIT_MAIL_MAX_CONNECTIONS_PER_USER` | `4` | Mail server connections open at once per person (at most the server-wide value) |
| `WEMAILIT_MAIL_MAX_MESSAGE_MB` | `64` | Largest message downloaded, in MiB (1–256) |
| `WEMAILIT_MAIL_MAX_ATTACHMENT_MB` | `40` | Largest attachment a person can download, in MiB after decoding (1–256). The attachment comes out of its message, so the message must also fit `WEMAILIT_MAIL_MAX_MESSAGE_MB` (base64 makes a 40 MiB file about 54 MiB). A person can run 2 downloads at once and 60 a minute, the whole server 4. |
| `WEMAILIT_MAILBOX_LOGIN_CONCURRENCY` | `4` | Mailbox Login password checks running at once, whole server (1–64) |
| `WEMAILIT_MAILBOX_LOGIN_MAX_PEOPLE` | `1000` | Most people Mailbox Login creates automatically (1–1000000). When reached, a Mailbox Login for a new address gets the usual `401` and an `auth.mailbox_people_limit` audit entry; people already created keep signing in. |
| `WEMAILIT_SSO_MAX_PEOPLE` | `1000` | Most people Single Sign-On creates (1–1000000). When reached, a sign-in with a new identity is refused (`auth.sso_refused`, reason `people_limit`); people already linked keep signing in. See [Sign-In](sign-in.md#single-sign-on). |
| `WEMAILIT_BACKGROUND_SYNC_MINUTES` | `5` | How often, in minutes, the server syncs each account by itself (0–1440; `0` turns background sync off, and with it new mail arriving at once). New mail in the Inbox does not wait for this when the mail server offers IMAP IDLE, as Mailcow does. Only the accounts of people with a mail window in view, or seen in the last 30 minutes, are synced, and background syncs use at most a quarter of `WEMAILIT_MAIL_MAX_CONNECTIONS`. See [Mail sync: Background Sync](mail-sync.md#background-sync). |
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

**Look Up during setup.** Under **Use A Different Mail Server**, **Look Up** fetches the
mail settings an email address's domain publishes, from the server: one HTTPS `GET`
to `autoconfig.<domain>` (port 443, the address in the query), and only if nothing is
there one to the domain's web site (without the address); each at most 64 KB and 10
seconds, redirects followed only inside that domain, never to a private, loopback,
link-local, metadata, shared or reserved address (`WEMAILIT_IMAGES_DENY` applies too).
The servers it suggests are only looked up in DNS, never connected to; one on a
private address is dropped, and using a suggestion clears **This Mail Server Is On A
Private Network**, so a looked-up server never gets that allowance unless you tick it
again. It needs the setup session, shares Detect Settings' turn, and is limited (ten
per setup session, ten per client address and a hundred per server every 15 minutes,
on top of the engine's ten per 10 minutes, which all setup sessions share). Each lookup is in the audit log as
`setup.mail_settings_looked_up` with the domain and the outcome; the address is never
logged. Your firewall needs outbound HTTPS for it; without it Look Up says nothing was
found and you type the servers.

**Detect Settings during setup.** The Mailcow step's **Detect Settings** is the other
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
  `server`) and each person's synced mail, contacts and calendars (schema `mail`).
- **The data volume** (`wemailit-data`, mounted at `/var/lib/wemailit`): the master key
  `secret.key` unless you configured one, an old `server.db` or `mail.db` of an
  earlier version until it is imported, and after an upgrade the old SQLite files,
  renamed to `*.imported-<time>`.

The `wemailit` container runs as an unprivileged user (UID 10001) with a read-only
filesystem and has a built-in health check (`wemailit-server --healthcheck`); the data
volume is its only writable location.

**Back up the database and the master key together.** The database alone cannot open
the stored secrets; anyone with both can. Keep backups as private as the server. The
commands below put them in a `backup` folder of the checkout, which Git and the image
build ignore.

Every command here is given for Linux (`sh`) and for Windows PowerShell. The dump is
written inside the `db` container (`pg_dump -f`) and copied out with
`docker compose cp`, because piping a binary dump through PowerShell (`>` or `<`)
silently corrupts it. In Git Bash, run `export MSYS_NO_PATHCONV=1` first, or paths such
as `/tmp/...` are rewritten into Windows paths.

**Back up the database** while everything runs (one consistent snapshot of all
schemas). The `pg_restore --list` step checks that the dump can be read; each backup
gets its own name, so an earlier one is never overwritten.

Linux:

```sh
mkdir -p backup && chmod 700 backup
stamp=$(date +%Y%m%d-%H%M%S)
docker compose exec -T db pg_dump -U postgres -d wemailit -Fc -f /tmp/wemailit.dump \
  && docker compose exec -T db pg_restore --list /tmp/wemailit.dump > /dev/null \
  && docker compose cp db:/tmp/wemailit.dump "backup/wemailit-db-$stamp.dump" \
  && echo "saved backup/wemailit-db-$stamp.dump" || echo "THE BACKUP FAILED"
docker compose exec -T db rm -f /tmp/wemailit.dump
```

Windows PowerShell:

```powershell
New-Item -ItemType Directory -Force backup | Out-Null
$stamp = Get-Date -Format yyyyMMdd-HHmmss
docker compose exec -T db pg_dump -U postgres -d wemailit -Fc -f /tmp/wemailit.dump
if ($LASTEXITCODE -eq 0) { docker compose exec -T db pg_restore --list /tmp/wemailit.dump | Out-Null }
if ($LASTEXITCODE -eq 0) { docker compose cp db:/tmp/wemailit.dump "backup\wemailit-db-$stamp.dump" }
if ($LASTEXITCODE -eq 0) { "saved backup\wemailit-db-$stamp.dump" } else { 'THE BACKUP FAILED' }
docker compose exec -T db rm -f /tmp/wemailit.dump
```

**Back up the data volume** (the key, and any old SQLite files).
`--volumes-from` uses whatever volume the `wemailit` container has, whatever the
Compose project is called. The server no longer writes to the volume except a new key
file, but stopping it for the copy keeps the steps the same for every version:

Linux:

```sh
docker compose stop wemailit
docker run --rm --volumes-from "$(docker compose ps -aq wemailit)":ro \
  -v "$PWD/backup":/backup alpine sh -c \
  'tar czf /backup/wemailit-data-$(date +%Y%m%d-%H%M%S).tar.gz -C /var/lib/wemailit . && ls -l /backup'
docker compose start wemailit
```

Windows PowerShell:

```powershell
docker compose stop wemailit
$c = docker compose ps -aq wemailit
docker run --rm --volumes-from "${c}:ro" -v "${PWD}\backup:/backup" alpine sh -c 'tar czf /backup/wemailit-data-$(date +%Y%m%d-%H%M%S).tar.gz -C /var/lib/wemailit . && ls -l /backup'
docker compose start wemailit
```

**Restoring the database.** This replaces what is in the database with the backup:
everything written since the backup is lost. Use your backup's file name;
`--single-transaction` means a restore that fails changes nothing. The same commands
work in both shells (write `backup\...` in PowerShell):

```sh
docker compose stop wemailit
docker compose cp backup/wemailit-db-20261130-120000.dump db:/tmp/restore.dump
docker compose exec -T db pg_restore -U postgres -d wemailit --clean --if-exists --single-transaction --exit-on-error /tmp/restore.dump
docker compose exec -T db rm -f /tmp/restore.dump
docker compose start wemailit
```

Restore the master key from the same time (or keep the one you have, if it has not
changed).

**PostgreSQL updates.** `postgres:18-alpine` follows PostgreSQL 18's minor releases
(18.1, 18.2, ...), which need nothing but a pull and a restart: `docker compose pull db`,
then `docker compose up -d db`. A new **major** version (19 and later) cannot open an 18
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

#### Upgrading A Docker Install To PostgreSQL

Earlier versions kept the server's data in `server.db` and the mail in `mail.db`, in
the data volume. This version imports both by itself at its first start (see
[Upgrading To PostgreSQL](#upgrading-to-postgresql),
[The Old Mail Store](#the-old-mail-store-maildb) and
[Both Files, Or One](#both-files-or-one) under Database).

Try it on a copy of your data first if you can (a second Compose project with a copy
of the volume and **its own image name**, so it does not replace the image your server
runs; the owner test checklist shows how). Each step gives the commands for Linux and
for Windows PowerShell; in Git Bash run `export MSYS_NO_PATHCONV=1` first.

1. **Keep what you run now**, for going back: tag the image the running container
   really uses (not whatever `wemailit-web:local` points at now: a test build may have
   moved it), and keep a copy of your `compose.yaml` with your own settings.

   Linux:

   ```sh
   docker image tag "$(docker inspect --format '{{.Image}}' "$(docker compose ps -q wemailit)")" wemailit-web:before-postgres
   cp compose.yaml compose.yaml.before-postgres
   docker image ls wemailit-web
   ```

   Windows PowerShell:

   ```powershell
   $id = docker inspect --format '{{.Image}}' (docker compose ps -q wemailit)
   docker image tag $id wemailit-web:before-postgres
   Copy-Item compose.yaml compose.yaml.before-postgres
   docker image ls wemailit-web
   ```

   The list must show `before-postgres`. (Running a released image instead? Note its
   tag.)

2. **Stop WeMailIt and back up the data volume.** The import never changes or deletes
   the old files, but a backup costs little. `--volumes-from` copies the volume the
   container really uses, whatever the project is called.

   Linux:

   ```sh
   docker compose stop wemailit
   mkdir -p backup && chmod 700 backup
   docker run --rm --volumes-from "$(docker compose ps -aq wemailit)":ro \
     -v "$PWD/backup":/backup alpine sh -c \
     'tar czf /backup/wemailit-data-before-postgres.tar.gz -C /var/lib/wemailit . && tar tzvf /backup/wemailit-data-before-postgres.tar.gz'
   ```

   Windows PowerShell:

   ```powershell
   docker compose stop wemailit
   New-Item -ItemType Directory -Force backup | Out-Null
   $c = docker compose ps -aq wemailit
   docker run --rm --volumes-from "${c}:ro" -v "${PWD}\backup:/backup" alpine sh -c 'tar czf /backup/wemailit-data-before-postgres.tar.gz -C /var/lib/wemailit . && tar tzvf /backup/wemailit-data-before-postgres.tar.gz'
   ```

   The listing must show `server.db`, `mail.db` and `secret.key`; **stop here if it
   does not.** (With only one of the two databases the new version refuses to start
   unless you state that the other really does not exist: see
   [Both Files, Or One](#both-files-or-one).) The archive holds `secret.key` and every
   stored secret: keep it private.

3. **Get the new version** (`git pull`, or the new release's tag). If you changed
   `compose.yaml`, `git pull` refuses to overwrite it. Either move your changes into a
   `compose.override.yaml` (Compose merges it, Git never touches it) and run
   `git checkout -- compose.yaml` before pulling, or run
   `git stash push -m before-postgres -- compose.yaml`, `git pull`, `git stash pop` and
   resolve the differences. Your copy from step 1 keeps the old file either way.

4. **Make the two password files** (once): as in
   [Web Client (Docker)](#web-client-docker), with the Linux or the PowerShell commands
   there (never `>` in PowerShell).

   The new `compose.yaml` only adds the `db` service, the `wemailit-db` network and
   volume, the init script mount, the two `WEMAILIT_DATABASE_*` variables and the
   secrets. The data volume keeps its name and mount point.

5. **Start** (the same in both shells):

   ```sh
   docker compose up -d --build
   docker compose logs -f wemailit
   ```

   `db` starts first and creates an empty database; `wemailit` starts when it is
   ready. On this first start the server, before it listens:

   - checks that both files are there (or refuses before importing anything, see step
     2);
   - copies `server.db` into the schema `server`, then `mail.db` into the schema
     `mail`, table by table, logging its progress, and checks every row against the
     files;
   - commits each only when everything matches. If anything fails, that schema stays
     empty, its file stays untouched, no setup code is issued, and the server stops
     with the reason; the next start tries again from scratch (a `server.db` imported
     before a failed `mail.db` import stays imported and renamed);
   - after each commit, renames the file to `<name>.imported-<UTC time>`, with the time
     this start began, the same for both files, for example
     `server.db.imported-20261130T120000Z` and `mail.db.imported-20261130T120000Z`
     (with their `-journal`, `-wal` and `-shm` files, as
     `server.db.imported-20261130T120000Z-wal` and so on), and logs the new names.
     **They are never deleted by WeMailIt.**

   A large `mail.db` can take minutes; the log says what it does at least every 30
   seconds. The health check gives it 5 minutes before failures count; if
   `docker compose ps` shows `unhealthy` while the log still shows progress, wait. The
   data volume needs free space of about twice the size of `mail.db` plus 64 MiB (the
   import refuses with the amount needed otherwise), and **the database volume needs
   about as much again** for the imported mail. If the import fails, the container is restarted
   (`restart: unless-stopped`) and the import starts again from scratch: when the log
   shows the same failure a second time, run `docker compose stop wemailit`, keep the
   log, and go back (step 8) until it is fixed.

6. **Check** (the same in both shells; in Windows PowerShell write `curl.exe`):

   ```sh
   curl http://localhost:8080/api/v1/health
   docker compose exec wemailit ls -l /var/lib/wemailit
   docker compose exec db psql -U postgres -d wemailit -c '\dn'
   ```

   The health answer is `{"status":"ok",...}`; the data volume shows the
   `*.imported-<time>` files and `secret.key`; the schema list shows `server` (and
   `mail`) owned by `wemailit`, and `public` owned by `pg_database_owner`. Sign in with
   your existing administrator account (and two-step verification), open Admin and
   check your people, and open some mail. No setup code appears in the log: if one
   does, stop and see step 8.

7. **Back up the database** (see [Data And Backups](#data-and-backups)). Once you are
   satisfied, delete the renamed files yourself: they still hold password hashes,
   encrypted mailbox passwords and cached mail of every mailbox.

8. **Going back.** If the new version does not work for you, go back to the previous
   image with the untouched old files. What was changed in WeMailIt since the upgrade
   (new sessions, settings, drafts saved on the server) is not in them.

   The script below renames, for `server.db` and for `mail.db`, the files of **one**
   import back: `X.imported-<time>` to `X`, `X.imported-<time>-journal` to
   `X-journal` and `X.imported-<time>-wal` to `X-wal` (SQLite needs both next to the
   file: a `-journal` undoes a change the old server had not finished, a `-wal` holds
   changes not yet in the file), and deletes `X.imported-<time>-shm` (only an index
   SQLite makes again). It first checks everything and stops, renaming nothing, when
   files of two imports of the same file are there (two times: move one set away
   first, or a side file of one could land next to the other's main file), when a
   name it would use is taken, or when a name is not one WeMailIt makes. It never
   replaces a file (`mv -n`, and a check that the file really moved). Then the
   commands put your old `compose.yaml` (with your settings) and the image from step
   1 back, keeping the new `compose.yaml` as `compose.yaml.postgres`. The script runs
   in a small Alpine container that mounts the data volume; it is the same in both
   shells.

   Linux (the script is between the single quotes):

   ```sh
   docker compose stop wemailit db
   docker run --rm --volumes-from "$(docker compose ps -aq wemailit)" alpine sh -c '
   cd /var/lib/wemailit || exit 1
   for x in server.db mail.db; do
     one=
     for f in $x.imported-*; do
       [ -e $f ] || continue
       r=${f#$x.imported-}; s=${r#????????T??????Z}; t=${r%$s}
       case x$s in x|x-journal|x-wal|x-shm) ;; *) echo $f is not a name WeMailIt makes. Nothing was renamed.; exit 1 ;; esac
       [ x$t = x ] && { echo $f is not a name WeMailIt makes. Nothing was renamed.; exit 1; }
       if [ x$one = x ]; then one=$t; elif [ $one != $t ]; then echo $x has files of two imports, $one and $t: move one set away first. Nothing was renamed.; exit 1; fi
     done
     [ x$one = x ] && continue
     for s in -main -journal -wal -shm; do
       s=${s#-main}
       if [ -e $x$s ]; then echo $x$s exists: move it away first. Nothing was renamed.; exit 1; fi
     done
   done
   for x in server.db mail.db; do
     for f in $x.imported-*; do
       [ -e $f ] || continue
       r=${f#$x.imported-}; s=${r#????????T??????Z}
       if [ x$s = x-shm ]; then rm -f -- $f; else mv -n -- $f $x$s; if [ -e $f ]; then echo could not rename $f; exit 1; fi; fi
     done
   done
   ls -l' && {
     cp compose.yaml compose.yaml.postgres
     cp compose.yaml.before-postgres compose.yaml
     docker image tag wemailit-web:before-postgres wemailit-web:local
     docker compose up -d --no-build wemailit
   }
   ```

   Windows PowerShell (the script in a here-string; Windows line ends are taken out
   before it goes to the container):

   ```powershell
   docker compose stop wemailit db
   $c = docker compose ps -aq wemailit
   $script = @'
   cd /var/lib/wemailit || exit 1
   for x in server.db mail.db; do
     one=
     for f in $x.imported-*; do
       [ -e $f ] || continue
       r=${f#$x.imported-}; s=${r#????????T??????Z}; t=${r%$s}
       case x$s in x|x-journal|x-wal|x-shm) ;; *) echo $f is not a name WeMailIt makes. Nothing was renamed.; exit 1 ;; esac
       [ x$t = x ] && { echo $f is not a name WeMailIt makes. Nothing was renamed.; exit 1; }
       if [ x$one = x ]; then one=$t; elif [ $one != $t ]; then echo $x has files of two imports, $one and $t: move one set away first. Nothing was renamed.; exit 1; fi
     done
     [ x$one = x ] && continue
     for s in -main -journal -wal -shm; do
       s=${s#-main}
       if [ -e $x$s ]; then echo $x$s exists: move it away first. Nothing was renamed.; exit 1; fi
     done
   done
   for x in server.db mail.db; do
     for f in $x.imported-*; do
       [ -e $f ] || continue
       r=${f#$x.imported-}; s=${r#????????T??????Z}
       if [ x$s = x-shm ]; then rm -f -- $f; else mv -n -- $f $x$s; if [ -e $f ]; then echo could not rename $f; exit 1; fi; fi
     done
   done
   ls -l
   '@ -replace "`r", ''
   docker run --rm --volumes-from $c alpine sh -c $script
   if ($LASTEXITCODE -eq 0) {
     Copy-Item compose.yaml compose.yaml.postgres
     Copy-Item -Force compose.yaml.before-postgres compose.yaml
     docker image tag wemailit-web:before-postgres wemailit-web:local
     docker compose up -d --no-build wemailit
   }
   ```

   If the script stopped, it says why and renamed nothing; fix that and run the step
   again. Otherwise check that the listing shows `server.db` and `mail.db` again and no
   `*.imported-*` file. The `image tag` line puts the image from step 1 back under the
   name the old `compose.yaml` uses, and `--no-build` keeps Compose from building the
   new source. The stopped `db` container and its volume stay as they are (Compose may
   call the container an orphan; leave it). If the renamed files are missing, restore
   the archive from step 2 into the volume instead.

   **Before upgrading again**, empty the database with the commands below. Otherwise
   the new version does not import the files again: the schemas hold the record of
   the first import, so an unchanged file is quietly renamed again and the server
   runs on what PostgreSQL holds from the first import, and a file that changed since
   (the previous version ran on it) stops the start with a message naming both ways
   out.

   > **Warning: the commands below delete everything WeMailIt stored in PostgreSQL.**
   > Run them only after going back with step 8, and never on a WeMailIt you are
   > using with PostgreSQL. Your SQLite files are not touched. The dump made first is
   > the only copy of what was written while the new version ran; nothing is deleted
   > unless that dump was made, checked and copied out, and each run saves it under a
   > new name.

   Linux:

   ```sh
   cp compose.yaml.postgres compose.yaml
   docker compose stop wemailit
   docker compose up -d --wait db
   stamp=$(date +%Y%m%d-%H%M%S)
   docker compose exec -T db pg_dump -U postgres -d wemailit -Fc -f /tmp/before-retry.dump \
     && docker compose exec -T db pg_restore --list /tmp/before-retry.dump > /dev/null \
     && docker compose cp db:/tmp/before-retry.dump "backup/before-retry-$stamp.dump" \
     && docker compose exec -T db psql -X -v ON_ERROR_STOP=1 -U postgres -d wemailit \
          -c 'DROP SCHEMA IF EXISTS server CASCADE' -c 'DROP SCHEMA IF EXISTS mail CASCADE'
   ```

   Windows PowerShell (the block stops at the first failure):

   ```powershell
   & {
     Copy-Item -Force compose.yaml.postgres compose.yaml
     docker compose stop wemailit
     docker compose up -d --wait db
     if ($LASTEXITCODE -ne 0) { throw 'The database did not start: nothing was deleted.' }
     $stamp = Get-Date -Format yyyyMMdd-HHmmss
     docker compose exec -T db pg_dump -U postgres -d wemailit -Fc -f /tmp/before-retry.dump
     if ($LASTEXITCODE -ne 0) { throw 'The dump failed: nothing was deleted.' }
     docker compose exec -T db pg_restore --list /tmp/before-retry.dump | Out-Null
     if ($LASTEXITCODE -ne 0) { throw 'The dump cannot be read: nothing was deleted.' }
     docker compose cp db:/tmp/before-retry.dump "backup\before-retry-$stamp.dump"
     if ($LASTEXITCODE -ne 0) { throw 'The dump could not be copied out: nothing was deleted.' }
     docker compose exec -T db psql -X -v ON_ERROR_STOP=1 -U postgres -d wemailit -c 'DROP SCHEMA IF EXISTS server CASCADE' -c 'DROP SCHEMA IF EXISTS mail CASCADE'
   }
   ```

   Then start again from step 2: the tag `wemailit-web:before-postgres` and
   `compose.yaml.before-postgres` from step 1 still hold the old image and file, and
   `compose.yaml` is the new one again.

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

### People And Linked Desktop Apps

**Administration · People** lists everyone with a WeMailIt sign-in, blocked
people included. **Block Person**
stops a person's WeMailIt sign-in at once: their sessions end, sign-in and
Mailbox Login are refused, their saved mail passwords are deleted and their
linked desktop apps lock at their next check-in. People are never deleted;
**Unblock Person** lets them sign in again. You cannot block yourself, so the
administrator who blocks always remains one. The recovery sign-in can read People and
a person's panel, and can **Unblock** another person or **Remove** one of their
passkeys (with a fresh Confirm It Is You, never for yourself): an administrator can
always recover another person's account. It cannot add or block people, use the
Mailcow buttons there, or see or change Devices: sign in normally for those. See
[Recovery Sign-In](sign-in.md#recovery-sign-in).

A person's panel shows their **WeMailIt Password**. **Reset WeMailIt Password** makes a
one-time link with which they choose a new one (also on **Administration · Two-Step
Verification**); **Withdraw Link** stops an open link. From the recovery sign-in both
need a fresh Confirm It Is You and are never offered for an administrator. Blocking a
person withdraws their open password link too, and a blocked person gets none until
unblocked. See
[Resetting Someone's WeMailIt Password](sign-in.md#resetting-someones-wemailit-password).

Block Person can also block sign-in in Mailcow (Mailcow's `active: 2`: mail is
still delivered). That is not instant: open Mailcow sessions stay, and Mailcow
may accept a cached sign-in for about 5 minutes. It needs
[Mailcow Control](#mailcow-control) set up with a read-write key and **Let WeMailIt
Change Things In Mailcow** on; the People page's Mailcow card shows the state and
**Set Up Mailcow** opens **Administration · Mailcow**. The first Mailcow change of a
session asks **Confirm It Is You**. Blocking a person always withdraws their mailbox's
open password links, with or without the Mailcow box. Mailcow never stops the WeMailIt
block: without Mailcow control (or with a read-only key, a key Mailcow refuses, Mailcow
not answering, another Mailcow change of the person still running, or the Mailcow
confirmation still missing) Block Person blocks WeMailIt and shows **Partly Done** with
the reason, and **Try Again** where it can work. If Mailcow did not answer, the person
shows **Not Known** with **Try Again**; nothing is guessed. A change Mailcow takes long
to answer finishes on the server even if you close the page, and is recorded.

**Administration · Devices** lists linked desktop apps. **Lock Device** and
**Unlink Device** apply at the app's next check-in (every 5 minutes); the mail
stays on that computer. An app that stays offline locks itself after 7 days. A
person links an app in the browser by typing the code the app shows (the page
never shows it, and five wrong codes cancel the request); see
[Linking The Desktop App](desktop-link.md).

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
and it does not show new-mail notifications yet. On a phone it uses the same layout as
the web client in a phone's browser (see
[On A Phone Or In A Narrow Window](mail-window.md#on-a-phone-or-in-a-narrow-window)).

## Desktop App

There are no installers yet. A release carries the Windows app as a zip to unpack and
run (see [Releases](releases.md#using-a-release)). To build and run the desktop app from source, follow
[Development](development.md#desktop-app). Planned installer formats: NSIS (`.exe`) on
Windows, `.deb` and AppImage on Linux.
