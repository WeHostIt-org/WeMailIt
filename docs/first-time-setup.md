# First Time Setup

The first time WeMailIt starts it asks a few questions before it shows the mail window.
The web client and the desktop app ask different questions:

- **Web client** (in a browser): the person who runs the server sets it up once for
  everyone: the first administrator, the mail server, and how people sign in.
- **Desktop app**: you add your own mail account and pick how the app looks.

> **Early development.** Server setup works end to end, but of the sign-in methods only
> Local Accounts can sign people in today, and the mail window still shows sample mail.
> The desktop app cannot connect to mail servers yet. See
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

The wizard has five steps, listed on the left. A step you have not reached yet is
locked; finished steps show a check mark and can be revisited. **Back** and
**Continue** are at the bottom, and Continue first checks the current step: if something
is missing, the first problem gets the focus and each field says what to fix.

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
  and optionally a **Mailcow API Key**. **Detect Settings** is not available yet; the
  wizard says so and saves the host name.
- **Use A Different Mail Server**: the IMAP host (993 with TLS or 143 with STARTTLS) and
  the SMTP host (465 with TLS or 587 with STARTTLS). A Sieve host and a calendar and
  contacts (CalDAV/CardDAV) address are optional.
- **This Mail Server Is On A Private Network** (off by default): tick it when the mail
  server is on the same private network as WeMailIt, for example a Mailcow on a `10.x`
  or `192.168.x` address reached by its host name. WeMailIt refuses private addresses
  unless this is ticked, and then allows them for this mail server only (see
  [Install](install.md#mail-limits)). The Review step shows it as **Private Network**.
- **Skip This Step**: add the mail server later. Mailbox Login (next step) then needs a
  server of its own, or has to be turned off.

The wizard saves the mail server settings without connecting to the mail server.
WeMailIt first connects when someone signs in with Mailbox Login.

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
  provider's allowed redirect URLs. **Test Connection** is not available yet; the
  provider is first contacted when someone presses its button. Signing in this way needs
  `WEMAILIT_PUBLIC_URL` (the redirect URL is made from it). People are never linked to
  an existing account by email address, and administrators cannot use single sign-on
  unless allowed later in the sign-in settings. See
  [Sign-In: Single Sign-On](sign-in.md#single-sign-on).

See [Sign-In](sign-in.md) for what each setting means.

#### 5. Review

Every choice, grouped by step, with an **Edit** link back to that step, and a preview
of the sign-in page people will see. If anything is missing, **Things Need Attention**
lists it with a **Fix** button that jumps to the right step, and **Finish Setup** stays
disabled until the list is empty.

When you choose **Finish Setup**, the server checks everything again (the wizard's
checks are a convenience, not a safeguard). If it does not accept a value, the wizard
lists each problem with a **Fix** button, opens the first step that needs a change and
puts the focus on the field. Otherwise the server saves everything in one database
transaction, creates the administrator, turns the Setup Code off, and signs you in as
the administrator. **Open WeMailIt** then opens the mail window.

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
   password). Choose **Enter Settings Manually** to type the IMAP and SMTP servers
   yourself.
3. **WeMailIt Server (Optional)**: connect to your organisation's WeMailIt server, or
   skip to work on this computer only.
4. **Appearance**: theme (Match System, Light, Dark) and density (Comfortable,
   Compact). These are saved on this computer and can be changed later in the mail
   window's top bar.
5. **Done**: a summary, then **Open WeMailIt**.

The app remembers that the first run is finished and goes straight to the mail window
next time.

In this version the desktop app **checks what you type but does not save the account or
connect to it**: the mail window shows sample data, and the password is forgotten when
setup closes. **Detect Settings** and **Check Server** are shown but not available yet,
and the notification and start-up options are off and cannot be changed yet.

## What Works Today

| Part | Status |
|---|---|
| Web setup wizard and the server side of setup (`/api/v1/setup/…`) | Works; signs the administrator in (after setting up two-step verification when asked) |
| Local Accounts sign-in, sign-out, Recovery Sign-In | Works |
| Two-step verification (authenticator app, recovery codes) | Works; asked at the end of setup when chosen |
| Mailbox Login | Works (see [Sign-In](sign-in.md#mailbox-login)) |
| Single Sign-On | Works (see [Sign-In](sign-in.md#single-sign-on)); its sessions cannot open mail yet |
| Self-registration | Saved during setup; not available yet |
| Mailcow Detect Settings, single sign-on Test Connection | Not available yet; the wizard says so and saves what you typed |
| Connecting to the mail server | Not available yet; the mail window shows sample mail |
| Desktop first run: account checks, appearance | Built; the account is not saved or connected |
| Desktop Detect Settings, Check Server | Not available yet |

Developers can try the screens without a server against a built-in fake, see
[Development](development.md#trying-setup-and-sign-in-without-a-server).
