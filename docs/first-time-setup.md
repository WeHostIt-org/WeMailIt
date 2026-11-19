# First Time Setup

The first time WeMailIt starts it asks a few questions before it shows the mail window.
The web client and the desktop app ask different questions:

- **Web client** (in a browser): the person who runs the server sets it up once for
  everyone: the first administrator, the mail server, and how people sign in.
- **Desktop app**: you add your own mail account and pick how the app looks.

> **Early development.** The setup screens are built, but the WeMailIt server does not
> offer setup yet, and the desktop app cannot connect to mail servers yet. See
> [What Works Today](#what-works-today) before you try it.

## Web Client: Setting Up The Server

When you open a WeMailIt server that has not been set up, every visitor sees the setup
wizard instead of the sign-in page. It has five steps, listed on the left. A step you
have not reached yet is locked; finished steps show a check mark and can be revisited.
**Back** and **Continue** are at the bottom, and Continue first checks the current step:
if something is missing, the first problem gets the focus and each field says what to
fix.

Nothing is saved until you choose **Finish Setup** on the last step. If you close the
browser before that, you start again.

### 1. Welcome

- **Setup Code**: proves you run the server. The server prints it in its log when it
  first starts. With Docker:

  ```sh
  docker compose logs wemailit | grep "Setup Code"
  ```

  WeMailIt checks the code with the server when you choose Continue. After too many
  wrong attempts the server stops accepting codes for a while.
- **Language**: English (United States). Other languages are listed but not available
  yet.
- **Theme**: Match System, Light or Dark. This only changes how setup looks in this
  browser; it is not a server setting.

### 2. Administrator

The first administrator is a local WeMailIt account that can always sign in, even if
single sign-on or the mail server stops working. Enter a name, an email address and a
password of at least 12 characters (twice). The meter under the password shows how
strong it is. **Set Up Two-Step Verification At First Sign-In** is on by default.

### 3. Mail Server (Optional)

- **Mailcow**: enter the host name you use for the Mailcow admin page, without
  `https://`. **Detect Settings** asks the server to look up the IMAP, SMTP, Sieve and
  calendar addresses. The **Mailcow API Key** is optional; with it, WeMailIt can show
  quarantined mail and spam scores.
- **Use A Different Mail Server**: enter the IMAP and SMTP host names and pick the port
  and security for each. Sieve and calendar/contacts addresses are optional.
- **Skip This Step**: add the mail server later. Mailbox Login (next step) then needs a
  server of its own, or has to be turned off.

### 4. Sign-In Methods

Turn on one or more ways for people to sign in. At least one has to stay on; the
administrator from step 2 can always sign in with their local password.

- **Local Accounts**: accounts with a WeMailIt password. Choose whether people can
  register themselves (optionally only with addresses at listed domains) and who must
  use two-step verification.
- **Mailbox Login**: people sign in with their email address and mailbox password,
  which WeMailIt checks against the mail server from step 3 or another IMAP server.
  You can limit it to listed domains, and choose whether the mailbox is added to the
  person's account at their first sign-in.
- **Single Sign-On**: one or more OpenID Connect providers. Pick a provider type
  (Authentik, Keycloak, Microsoft Entra ID, Google or Generic OIDC) to get sensible
  defaults, then enter the button name, issuer URL, client ID and client secret from
  your provider. Copy the **Redirect URL** into the provider's allowed redirect URLs.
  **Test Connection** asks the server to check the provider's discovery document.
  **Add Another Provider** adds one more card; each card has a **Remove** button while
  there is more than one.

### 5. Review

Every choice, grouped by step, with an **Edit** link back to that step, and a preview
of the sign-in page people will see. If anything is missing, **Things Need Attention**
lists it with a **Fix** button that jumps to the right step, and **Finish Setup** stays
disabled until the list is empty.

After **Finish Setup** the server saves everything, the Setup Code stops working, and
**Go To Sign-In** opens the sign-in page. See [Signing In](signing-in.md).

### Passwords And Secrets During Setup

The administrator password, the client secrets, the Mailcow API key and the Setup Code
stay in the page's memory until you choose Finish Setup. The browser never writes them
to its storage, the address bar or logs, and they are cleared from the page once the
server has accepted them.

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
| Setup screens, step checks, Review and the sign-in preview | Built |
| Server side of setup (`/api/v1/setup/…`) | Not available yet |
| Mailcow settings detection, single sign-on Test Connection | Not available yet; the wizard says so and saves what you typed |
| Desktop first run: account checks, appearance | Built; the account is not saved or connected |
| Desktop Detect Settings, Check Server | Not available yet |

Because the server does not answer `/api/v1/setup/status` yet, a browser that opens
today's WeMailIt server shows **Cannot Reach The Server** instead of the mail window. It
does this on purpose: when the web client cannot ask the server whether it is set up
and who is signed in, it shows nothing else. Developers can try the screens against a
built-in fake server, see [Development](development.md#trying-setup-and-sign-in-without-a-server).
