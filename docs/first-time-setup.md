# First Time Setup

The first time WeMailIt starts it asks a few questions before it shows the mail window.
The web client and the desktop app ask different questions:

- **Web client** (in a browser): the person who runs the server sets it up once for
  everyone: the first administrator, the mail server, and how people sign in.
- **Desktop app**: you add your own mail account and pick how the app looks.

> **Early development.** Server setup works end to end, and Local Accounts, Mailbox Login
> and Single Sign-On can sign people in; the web client then shows each person's own
> mail. The desktop app adds your mail account and shows its mail once it has synced. See
> [What Works Today](#what-works-today).

## Web Client: Setting Up The Server

A new WeMailIt server is not usable until someone who can read the server log sets it
up. Until then, every visitor sees the setup wizard instead of the sign-in page.

### The Setup Code

When the server starts and setup has not been completed, it prints a **Setup Code** to
its log:

```text
WARN Setup Code: K7QM-3XPA-H9WD -- enter it on the setup page to set up this server. It stops working when setup is finished.
```

With Docker:

```sh
docker compose logs wemailit | grep "Setup Code"
```

This is the only place WeMailIt ever writes a secret-like value to its log, on purpose:
whoever can read the server log is trusted to set up the server. The code:

- is 12 capital letters and digits without look-alikes (no `0`, `O`, `1` or `I`), shown
  as `XXXX-XXXX-XXXX`. Dashes, spaces and lower case are accepted;
- is new on every start while setup is incomplete (the previous one stops working);
- is replaced by a new one, printed to the log, after **5 wrong entries**. Only
  entries that could be a code (12 characters from the code alphabet) count; typos
  of the wrong length or with other characters are refused without counting, so
  random junk cannot fill the log with new codes;
- is stored only as a keyed hash, never in plain text;
- stops working for good once setup is complete.

When the code is replaced, every open setup session ends (anyone part-way through the
wizard must enter the new code). For **one minute** after a replacement no code is
checked at all; entries get "wait and try again". This stops someone from replacing the
code over and over.

Entering the code is also limited to 10 attempts per 15 minutes per client address; the
wizard says how long to wait. Once setup is complete, attempts are refused straight away
(`409 setup_completed`) and are not counted.

A correct code opens a **setup session** for one hour (an `HttpOnly`, `SameSite=Strict`
cookie). Everything else in setup needs it. If it runs out before you finish, Finish
Setup says so: go back to Welcome and enter the code again; your other answers are kept.

### The Wizard

The wizard has five steps. The first one, Welcome, looks like the server's sign-in page:
a dark panel about WeMailIt on the left (with a slowly turning field of points; it stays
still if your system asks for reduced motion, and is left out on a phone or in a short
window) and the step on the right: its fields, what setup will do, then **Continue**.
If you come back to Welcome from a later step, **Continue Where You Left Off** below
Continue takes you straight back to the furthest step you reached. From step 2 on, the steps are listed on
the left: a step you have not reached yet is locked; finished steps show a check mark and
can be revisited. **Back** and **Continue** are at the bottom. Continue first checks the
current step: if something is missing, the first problem gets the focus and each field
says what to fix.

Nothing is saved until you choose **Finish Setup** on the last step. If you close the
browser before that, you start again.

#### 1. Welcome

- **Setup Code**: WeMailIt checks it with the server when you choose Continue.
- **Language**: the default for everyone on this server. English (United States) is the
  only language available yet; the others are listed but cannot be chosen.
- **Theme**: Match System, Light or Dark. It changes how setup looks now and is saved as
  the server's default theme.

#### 2. Administrator

The first administrator is a local WeMailIt account that can always sign in, even if
single sign-on or the mail server stops working. Enter a name, an email address and a
password (twice) of 12 to 256 characters that is not the email address. The meter under
the password shows how strong it is.

**Set Up Two-Step Verification At First Sign-In** is on by default. With it on (or with
a policy that covers administrators, the default), finishing setup does not sign you
in yet: you first add WeMailIt to an authenticator app, enter a code, and save your
recovery codes (see [Signing In](signing-in.md#setting-it-up)). Have your phone ready.

#### 3. Mail Server (Optional)

- **Mailcow**: the host name you use for the Mailcow admin page, without `https://`,
  and optionally a **Mailcow API Key**. **Detect Settings** checks that host for
  Mailcow's services and lists what it found (see [Detect Settings](#detect-settings)).
  Whatever it finds, the host name is saved as you entered it.
- **Use A Different Mail Server**: the IMAP host (993 with TLS or 143 with STARTTLS) and
  the SMTP host (465 with TLS or 587 with STARTTLS). A Sieve host and a calendar and
  contacts (CalDAV/CardDAV) address are optional. **Find The Settings From An Email
  Address** can fill in IMAP and SMTP for you (see [Look Up](#look-up)).
- **This Mail Server Is On A Private Network** (off by default): tick it when the mail
  server is on the same private network as WeMailIt, for example a Mailcow on a `10.x`
  or `192.168.x` address reached by its host name. WeMailIt refuses private addresses
  unless this is ticked, and then allows them for this mail server only (see
  [Install](install.md#mail-limits)). The Review step shows it as **Private Network**.
- **Skip This Step**: add the mail server later. Mailbox Login (next step) then needs a
  server of its own, or has to be turned off.

Saving does not connect to the mail server; only **Detect Settings** does, when you
press it. Otherwise WeMailIt first connects when someone signs in with Mailbox Login.

##### Look Up

Under **Use A Different Mail Server**, type an address on your mail server (for
example your own) in **Find The Settings From An Email Address** and press **Look Up**.
The WeMailIt server asks that address's domain for the mail settings it publishes:
first `https://autoconfig.<domain>/` (what Mailcow serves), then, only if nothing is
there, the domain's web site. The address is sent to that domain only; no password is
needed or sent. **Stop**, or changing the address, ends it on the server too, and the
focus goes back to **Look Up**.

- **Settings Found** shows both servers' names in full, exactly as they will be used,
  and where they came from. Nothing is filled in yet: tick **I Have Checked Both Server
  Names**, then press **Use These Settings**. Mailbox Login will send people's passwords
  to these servers, so check that they are your mail provider's.
- Servers outside the address's domain need a second tick, **Use Servers Outside
  &lt;domain&gt;**, whose text names those servers in full. The warning is stronger when
  the settings came from the domain's web site, which anyone running that site can
  change.
- A new address, or Look Up again, clears the servers an earlier **Use These Settings**
  filled in (what you typed yourself stays). Changing a filled-in server or its port
  and security afterwards replaces the found box with **Settings changed by you**: the
  servers are then your own settings.
- Use These Settings turns **This Mail Server Is On A Private Network** off: a
  looked-up server is never given the private-network allowance by itself. Tick it again
  yourself if the server really is on your private network; ticking it after Use These
  Settings counts as a change, so the step shows **Settings changed by you** and no
  longer says the looked-up servers are public. The WeMailIt server never
  suggests a server on a private address; it says **Settings Not Used** instead.
- Only encrypted settings are used (IMAP 993 or 143, SMTP 465 or 587; TLS preferred).
  When the domain publishes none, or nothing at all, the step says so and lists **What
  WeMailIt Tried**; enter the servers yourself.
- Look Up shares Detect Settings' turn (one at a time: **Try Again Shortly**) and has its
  own limits (10 per setup session and per address in 15 minutes, and 10 in 10 minutes
  for the whole server during setup: **Too Many Lookups**); each one is written to the
  audit log with the domain and the outcome, never the address.
- When `autoconfig.<domain>` was asked often in the last minutes, or asked WeMailIt to
  wait, the step says **Try Again Shortly** and does not ask the web site instead.
- On a phone, Look Up goes under the address at full width, and the security of each
  server is written under its address.

Look Up exists only here. People linking their mailbox later (Settings → Mail
Accounts) always use the mail server you set, never one taken from their address.

##### Detect Settings

Detect Settings looks for Mailcow's standard services on the host you typed, without
signing in:

| Service | Where it looks | Security |
|---|---|---|
| IMAP | `host:993` | TLS |
| SMTP | `host:587` | STARTTLS |
| Sieve (filters, vacation replies) | `host:4190` | STARTTLS |
| CalDAV And CardDAV | `https://host/SOGo/dav/` | HTTPS |

These are the settings WeMailIt saves for a Mailcow server. For each one the wizard
shows it as found, or says plainly why not: no answer; something else answered (not
this service, or a server without `STARTTLS`); the port answered without encryption;
the encrypted connection could not be set up; the certificate could not be verified;
or this WeMailIt server could not load the certificates it checks others against (see
the server log). When nothing answers it says **No Mailcow Services Found**. You can
still continue: the host name is saved either way.

The answer names the host as the server reads it (lower case, without `https://`, an
IPv6 address in brackets); the **Mailcow Host Name** field keeps what you typed.
Changing the host name or the Private Network box while a detection runs stops it,
and its answer is not shown.

What it does not do:

- It never sends a password, and never uses or sends the Mailcow API Key.
- It never connects without encryption, and never accepts a certificate it cannot
  verify (an untrusted, expired or wrong-name certificate is reported, not used).
- It does not look anywhere else: no other ports, no autodiscover or autoconfig
  records, and no redirects at all (a redirect from `/SOGo/dav/`, even to the same
  host, counts as not found). A Mailcow behind a different port layout is not found;
  use **Use A Different Mail Server** for that.
- It refuses addresses WeMailIt never connects to (this machine, link-local and cloud
  metadata addresses, shared and reserved ranges) and contacts nothing for them. A host
  on a private address (`10.x`, `172.16–31.x`, `192.168.x`, `fd…`) is checked only when
  **This Mail Server Is On A Private Network** is ticked; the wizard asks you to tick it.
  If any address of the name is refused, the whole name is refused.
- It contacts at most two of the name's addresses (the first, and the first of the
  other IP version), and refuses a name with more than 16 addresses (**Too Many
  Addresses**). WeMailIt's own connection rules can also refuse a host (**Not Allowed
  By This Server's Connection Rules**); nothing is contacted then either.

One detection runs at a time per setup session (two on the whole server), it takes at
most about 17 seconds, and it is limited to ten every 15 minutes per setup session, ten
per client address and a hundred for the whole server; a refusal by one limit uses up
none of the others. Each detection is recorded in the audit log
(`setup.mail_server_detected`, with the host and what was found), including one that
was stopped because the page went away or the host changed (outcome `cancelled`).

#### 4. Sign-In Methods

Turn on one or more ways for people to sign in. At least one has to stay on; the
administrator from step 2 can always sign in with their password through
[Recovery Sign-In](sign-in.md#recovery-sign-in).

- **Local Accounts**: accounts with a WeMailIt password. **Require Two-Step Verification** chooses who must use it:
  **Administrators Only** (default), **Everyone**, or **Optional For Everyone**. Self-registration is
  saved but not available yet.
- **Mailbox Login**: people sign in with their email address and mailbox password,
  checked against the mail server from step 3 or another IMAP server. You can limit it
  to listed domains.
- **Single Sign-On**: one or more OpenID Connect providers. Pick a provider type
  (Authentik, Keycloak, Microsoft Entra ID, Google or Generic OIDC) to get sensible
  defaults, then enter the button name, issuer URL, client ID and client secret from
  your provider. The scopes must include `openid`. Copy the **Redirect URL**
  (`https://<your server>/auth/oidc/<button name as a slug>/callback`) into the
  provider's allowed redirect URLs. **Test Connection** checks the issuer (see
  [Test Connection](#test-connection)). Signing in this way needs
  `WEMAILIT_PUBLIC_URL` (the redirect URL is made from it). People are never linked to
  an existing account by email address, and administrators cannot use single sign-on
  unless allowed later in the sign-in settings. See
  [Sign-In: Single Sign-On](sign-in.md#single-sign-on).

See [Sign-In](sign-in.md) for what each setting means.

##### Test Connection

**Test Connection** on a Single Sign-On provider reads the provider's OpenID Connect
settings and signing keys from the issuer URL, with the same rules as a real sign-in. It
does not send the client ID or client secret; those are checked when someone first signs
in. Testing is optional: settings can be saved without it.

| Answer | What to do |
|---|---|
| **Connected** | Nothing. |
| **The Issuer Does Not Match** | Copy the issuer exactly as the provider shows it, including any `/` at the end. |
| **No Provider Found There**, **Not An OpenID Connect Provider** | Check the issuer URL. |
| **Could Not Connect**, **No Answer In Time** | Check the address, that this server can reach it, and its certificate. |
| **Address Not Allowed** | The address is private or internal. Finish setup, then turn on **Private Network** for the provider on the [Single Sign-On page](sign-in.md#the-single-sign-on-page). |
| **No Signing Key** | Choose a signing key at the provider. In Authentik this is **Signing Key** in the provider's settings. |
| **Signing Keys Not Available** | The provider's settings were read, but its keys could not be. Check the provider. |
| **Provider Not Supported** | Allow the authorization code flow, `S256` PKCE and a client secret at the provider. |

**This Server Needs Its Public Address** can appear next to any answer: set
`WEMAILIT_PUBLIC_URL` (see [Behind a Reverse Proxy](sign-in.md#behind-a-reverse-proxy))
and restart. Until then the provider's button on the sign-in page stays greyed out.

A test shares the limits of Detect Settings (one at a time, ten every 15 minutes) and is
recorded in the audit log (`setup.sso_tested`, with the host and what was found).
After setup, the same test is on the
[Single Sign-On page](sign-in.md#the-single-sign-on-page) in Administration.

#### 5. Review

Every choice, grouped by step, with an **Edit** link back to that step, and a small
picture of the sign-in page people will see (the whole page, with its dark panel, drawn
still). If anything is missing, **Things Need Attention**
lists it with a **Fix** button that jumps to the right step, and **Finish Setup** stays
disabled until the list is empty.

When you choose **Finish Setup**, the server checks everything again (the wizard's
checks are a convenience, not a safeguard). If it does not accept a value, the wizard
lists each problem with a **Fix** button, opens the first step that needs a change and
puts the focus on the field. Otherwise the server saves everything in one database
transaction, creates the administrator, turns the Setup Code off, and signs you in as
the administrator. **Setup Is Complete** then appears in the same look as the sign-in
page, with no steps left to go back to; **Open WeMailIt** opens the mail window.

Finishing works exactly once: if two people finish at the same time, one wins and the
other is told setup is already done. After setup, every setup request is refused. There
is no way to run setup again from the web; to start over, stop the server and delete its
data directory (see [Data And Backups](sign-in.md#data-and-backups)).

### Passwords And Secrets During Setup

The administrator password, the client secrets, the Mailcow API key and the Setup Code
stay in the page's memory until you choose Finish Setup. The browser never writes them
to its storage, the address bar or logs, and they are cleared from the page once the
server has accepted them.

### Setting Up Without The Wizard

You can also finish setup with `curl`, for example on a server without a browser. Over
plain `http://` this only works if the server was started with
`WEMAILIT_INSECURE_DEV_COOKIES=true`; otherwise use your `https://` address. Replace the
code, names, addresses and password with your own.

```sh
URL=http://127.0.0.1:8080/api/v1
JAR=$(mktemp)

# 1. Exchange the Setup Code for a setup session. Note csrfToken in the reply.
curl -s -c "$JAR" -H 'Content-Type: application/json' \
  -d '{"setupCode":"K7QM-3XPA-H9WD"}' "$URL/setup/session"

# 2. Finish setup. Put the csrfToken from step 1 in X-CSRF-Token.
curl -s -b "$JAR" -c "$JAR" -H 'Content-Type: application/json' \
  -H 'X-CSRF-Token: <csrfToken>' \
  -d @setup.json "$URL/setup/complete"
rm -f "$JAR"
```

A minimal `setup.json` with only Local Accounts:

```json
{
  "administrator": {
    "name": "Dana Reyes",
    "email": "dana@example.com",
    "password": "a long passphrase of your own"
  },
  "signInMethods": {
    "localAccounts": { "enabled": true },
    "mailboxLogin": { "enabled": false },
    "singleSignOn": { "enabled": false }
  }
}
```

The full request format, including the language, theme, mail server and single sign-on
providers, is the `SetupCompleteRequest` schema in `api/openapi.json`. If anything is
wrong, the reply is `422 validation_failed` with a `fields` list naming every problem.

Keep `setup.json` out of your shell history and delete it afterwards: it contains the
password.

## Desktop App: First Run

The first time the desktop app starts it shows five steps:

1. **Welcome**: what the app will do, and the language.
2. **Add Mail Account**: your name, email address and mailbox password (or an app
   password). **Detect Settings** first asks your mail domain for the settings it
   publishes (`autoconfig.<your domain>`, then its web site; your address is sent to
   that domain only, never your password). When it finds some, it shows both servers
   in full and where they came from; nothing is filled in or signed in to until you
   tick **I Have Checked Both Server Names** and press **Use These Settings**. Servers
   outside your domain, or on a private network, each need their own tick. A login name
   the settings name goes into **Login Name** under Server Settings (it is kept with the
   account, but cannot be seen or changed later: remove and add the account again to
   change it). Changing a used server, port, security or the Login Name shows
   **Settings changed by you** instead of the found settings. A new address, or Detect
   Settings again, clears what an earlier run filled in. **Stop** ends a lookup and the
   Mailcow check alike. When a used server's name points to a private network by the
   time you add the account, and the private-network tick did not name that server,
   nothing is connected to; this still holds after you type a Login Name or change a
   port, for every used server name you left as it was. Only
   when your domain publishes nothing (or the lookup cannot take your address) does
   Detect Settings look for a
   Mailcow server at `mail.<your domain>`
   (IMAP on port 993 with TLS, SMTP on port 587 with STARTTLS), with the same checks
   as the web setup's [Detect Settings](#detect-settings): one lookup, the addresses
   vetted first, at most two of them contacted, nothing sent without encryption. As
   on the desktop's other mail connections a private address is allowed, but this
   machine (`localhost`), link-local and cloud metadata addresses are never contacted,
   so a Mailcow on the same computer is not found that way. Choose **Enter Settings
   Manually** to type the IMAP and SMTP servers yourself; only TLS and STARTTLS are
   offered, and the server's certificate is always checked. **Continue** signs in to
   your incoming mail server with the password, then to your outgoing server to check
   that it can send (nothing is sent). Only when both work is the account added and the
   password saved in Windows Credential Manager; otherwise nothing is saved and the form
   says what to fix. If reading mail works but the outgoing server refuses the password,
   an **Outgoing Password** field appears: enter the separate sending password there if
   your mail server uses one.
3. **Link To A WeMailIt Server (Optional)**: choose **Use On This Computer Only** (or
   **Skip This Step**), or **Link To A WeMailIt Server** if your organisation runs one and
   asks you to link this app. Linking here is the same as in Settings → WeMailIt Server
   (see [Linking The Desktop App To A WeMailIt Server](desktop-server-link.md)): type the
   **Server Address** and press **Check Server** (or Enter), read **Linking Cannot Be
   Undone From This Computer** and tick the box, press **Link And Sign In**, confirm the
   server in the separate WeMailIt window, then sign in in your browser and type the code
   the app shows. The step then shows **Linked**, and the choice is not offered again:
   only your administrator can unlink the app. **Cancel** on the warning or under the
   code goes back to the address; nothing is linked. Choosing **Use On This Computer
   Only** or **Skip This Step** while the code is shown cancels the request the same way
   (finishing in the browser afterwards links nothing); while WeMailIt is still starting
   the link (its confirmation window may be open) both wait until it answers. Leaving the
   step with **Back** keeps the request: coming back shows the same code. Pressing
   **Continue** after choosing to link but before the link is done says so and stays on
   the step. The mail account
   from step 2 stays on this computer either way, and its mail still goes directly
   between the app and your mail server.
4. **Appearance**: theme (Match System, Light, Dark) and density (Comfortable,
   Compact). These are saved on this computer and can be changed later in the mail
   window's top bar or in Settings → Appearance.
5. **Done**: a summary, then **Open WeMailIt**.

The app remembers that the first run is finished and goes straight to the mail window
next time.

After setup the mail window shows the account's mail once you press **Sync**, or after
its first sync in the background, which follows within a minute and then every few
minutes (see [Background Sync](mail-sync.md#background-sync)). You can add more
accounts, change a password or remove an account later in **Settings → Accounts** (see
[Desktop App: Accounts](#desktop-app-accounts)).

Still not available in the desktop app's first run: calendars and contacts, and the
notification and start-up options (shown off; they cannot be changed yet).

## Desktop App: Accounts

Open **Settings** with the last button in the row under **New Message**. **Accounts** lists
the mail accounts on this computer with their servers, when they last synced and what
the last sync found:

- **Connected**: the last sync (or the check when it was added) worked.
- **Password Needed**: the mail server refused the saved password, or no password is
  saved. Mail already downloaded stays. Choose **Change Password**. In the mail window
  the sync chip says **Password Needed** too; press it for **Change Password** or
  **Sync Again**. Your other accounts keep syncing.
- **Cannot Connect**: the server could not be reached. It may be a short outage: press
  Sync again later.

The status comes from the last sync or check and is kept when WeMailIt restarts. A
timeout or a server that asks to wait shows Cannot Connect or nothing, and the saved
password stays.

**When WeMailIt removes a saved password.** Only when the incoming mail server answers a
sync with the standard "wrong user name or password" code (IMAP
`NO [AUTHENTICATIONFAILED]`) does WeMailIt remove the saved password, so it does not keep
trying it (which could lock the mailbox). Any other refusal (a plain `NO`, a notice such
as `NO [ALERT]` about a locked or disabled mailbox) shows Password Needed but keeps the
saved password, and so does finding no saved password. A refused password when sending,
opening a message or checking Server Settings is never removed.

- **Add Account** asks the same questions as First Time Setup. Nothing is saved until
  both mail servers accept the password; **Cancel** stops the check.
- **Change Password** signs in with the new password, and checks that the outgoing
  server accepts it for sending, before saving it in place of the old one in Windows
  Credential Manager. Tick **Use A Different Password For Sending**
  if your mail server uses a separate password for sending. If the check fails, the
  saved password stays as it was.
- **Remove Account** removes the account from this computer: its downloaded mail, and
  its saved passwords from Windows Credential Manager. **Nothing is deleted on the mail
  server.** If WeMailIt cannot delete the saved password, nothing is removed and it
  says so. You can add the account again later; its mail is downloaded again when you
  press Sync. Like adding accounts and changing passwords, removing is limited to 20
  times in 15 minutes.
- **Server Settings** changes an account's incoming and outgoing host, port and
  security. **Save And Check** signs in to the servers with the saved password (nothing
  is sent) before saving. Changing only the port or security, or only the outgoing
  server, keeps the downloaded mail. A new IMAP host asks first: its downloaded mail is
  removed from this computer, after the check worked, and downloaded again from the new
  server on the next Sync. If the check fails, nothing changes. If the server refuses
  the saved password, choose **Change Password**.

  **A new host is confirmed in a Windows dialog.** When the IMAP host or the SMTP host
  is not the one saved (a change of only the port or security does not count), Windows
  shows **Sign In To A New Mail Server?** before WeMailIt connects anywhere. It names the
  account, shows the saved server and the new server for each one that changes
  (incoming, outgoing), each on a line of its own, and says WeMailIt will sign in there
  with the saved password. A new server name longer than 100 characters is not
  accepted: Server Settings asks for a shorter one instead. **Cancel** is the default; only **Sign In** goes on. This question comes
  from WeMailIt itself, outside the app window, so nothing shown in the window can send
  your saved password to another server without you agreeing. If you choose Cancel,
  nothing is contacted or changed, and Server Settings says so.
- **Appearance** has the theme and density, as in First Time Setup. In the dark theme the
  messages you read are dark too: WeMailIt changes the sender's colours only as far as
  needed to keep the text readable, and leaves pictures as they are.

Passwords are never written to the mail database, to logs or to error messages, and
WeMailIt never shows a saved password.

## What Works Today

| Part | Status |
|---|---|
| Web setup wizard and the server side of setup (`/api/v1/setup/…`) | Works; signs the administrator in (after setting up two-step verification when asked) |
| Local Accounts sign-in, sign-out, Recovery Sign-In | Works |
| Two-step verification (authenticator app, recovery codes) | Works; asked at the end of setup when chosen |
| Mailbox Login | Works (see [Sign-In](sign-in.md#mailbox-login)) |
| Single Sign-On | Works (see [Sign-In](sign-in.md#single-sign-on)); its sessions open mail once the person has linked a mailbox (see [Linking Your Own Mailbox](sign-in.md#linking-your-own-mailbox)) |
| Self-registration | Saved during setup; not available yet |
| Mailcow Detect Settings (web setup) | Works: checks IMAP, SMTP, Sieve and CalDAV/CardDAV on the Mailcow host without signing in |
| Look Up from an email address (web setup, desktop Detect Settings) | Works against the test site; not yet tried against a real Mailcow's `autoconfig.<domain>` |
| Single sign-on Test Connection (web setup and Administration) | Works: checks the issuer and its signing keys, not the client ID and secret. Not yet tried against a real Authentik |
| Connecting to the mail server | Works: the server syncs and sends each person's own mail (see [Mail Sync](mail-sync.md)) |
| Desktop first run: adding a mail account, appearance | Works; the account's mail is downloaded when you press Sync and in the background |
| Desktop Settings → Accounts: add, change password, Server Settings, remove | Works |
| Desktop Detect Settings | Works (looks for the Mailcow layout; shows IMAP and SMTP only, Sieve and CalDAV/CardDAV are not shown yet) |
| Desktop first run: Link To A WeMailIt Server (step 3) | Works, the same link as Settings → WeMailIt Server |
| Desktop app: Mail Accounts and Sign-In Methods of a linked person | On the WeMailIt server's own pages; Settings → WeMailIt Server → Your WeMailIt Account opens them in the browser |

Developers can try the screens without a server against a built-in fake, see
[Development](development.md#trying-setup-and-sign-in-without-a-server).
