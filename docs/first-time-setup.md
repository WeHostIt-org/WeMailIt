# First-Time Setup

A new WeMailIt web server is not usable until someone with access to the server log
sets it up. Setup creates the first administrator, chooses how people sign in, and
optionally connects the mail server.

> **The setup pages are not built yet.** The server side described here is complete
> and tested, but the web UI still shows the sample mail window. Until the setup
> wizard lands, you can complete setup through the API (see
> [Setting Up Without the Wizard](#setting-up-without-the-wizard)).

## The Setup Code

When the server starts and setup has not been completed, it prints a **setup code** to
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

- is 12 characters of capital letters and digits without look-alikes (no `0`, `O`,
  `1` or `I`), shown as `XXXX-XXXX-XXXX`. Dashes, spaces and lower case are accepted;
- is new on every start while setup is incomplete (the previous one stops working);
- is replaced by a new one, printed to the log, after **5 wrong entries**;
- is stored only as a keyed hash, never in plain text;
- stops working for good once setup is complete.

Entering the code is also limited to 10 attempts per 15 minutes per client address.

A correct code opens a **setup session** for one hour: an `HttpOnly`, `SameSite=Strict`
cookie. Everything else in setup needs that session.

## The Steps

The wizard collects everything first and saves it in one step at the end. Nothing is
saved until you finish, and finishing works exactly once: if two people finish at the
same time, one wins and the other is told setup is already done.

1. **General.** Default language (`en-US`, `en-GB`, `de`, `es`, `fr`, `nl`) and theme
   (`system`, `light`, `dark`).
2. **Mail Server** (optional, can be added later):
   - **Mailcow**: the host name, plus an optional Mailcow API key.
   - **Other**: IMAP (port 993 with TLS or 143 with STARTTLS), SMTP (465 with TLS or
     587 with STARTTLS), and optionally a Sieve host and a CalDAV/CardDAV URL.

   Detecting server settings automatically is **not available yet**; the server says
   so rather than guessing.
3. **Sign-In Methods.** See [Sign-In](sign-in.md). At least one method must be on.
   Testing a single sign-on provider's connection is **not available yet**.
4. **Administrator.** Name, email address and a password of at least 12 characters
   (at most 256, not the email address). "Set up two-step verification at first
   sign-in" is on by default and recorded, but two-step verification itself is not
   available yet.

When you finish, the server validates everything again (the browser's checks are a
convenience, not a safeguard), saves it in one database transaction, creates the
administrator, turns the setup code off, and signs the administrator in.

**The administrator always has a password**, whatever sign-in methods you choose. It
is the way back in if single sign-on breaks; see
[Recovery Sign-In](sign-in.md#recovery-sign-in).

After setup, every setup endpoint refuses with `setup_completed`. There is no way to
re-run setup from the web; to start over, stop the server and delete its data
directory (see [Data and Backups](sign-in.md#data-and-backups)).

## Setting Up Without the Wizard

Until the setup pages exist, finish setup with `curl` from the server itself. The
server must have been started with `WEMAILIT_INSECURE_DEV_COOKIES=true` for this to
work over plain `http://`, or use your `https://` address instead. Replace the code,
names, addresses and password with your own.

```sh
URL=http://127.0.0.1:8080/api/v1
JAR=$(mktemp)

# 1. Exchange the setup code for a setup session. Note csrfToken in the reply.
curl -s -c "$JAR" -H 'Content-Type: application/json' \
  -d '{"setupCode":"K7QM-3XPA-H9WD"}' "$URL/setup/session"

# 2. Finish setup. Put the csrfToken from step 1 in X-CSRF-Token.
curl -s -b "$JAR" -c "$JAR" -H 'Content-Type: application/json' \
  -H 'X-CSRF-Token: <csrfToken>' \
  -d @setup.json "$URL/setup/complete"
rm -f "$JAR"
```

A minimal `setup.json` with only local accounts:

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

The full request format, including the mail server and single sign-on providers, is
the `SetupCompleteRequest` schema in `api/openapi.json`. If anything is wrong, the
reply is `422 validation_failed` with a `fields` list naming every problem.

Keep `setup.json` out of your shell history and delete it afterwards: it contains the
password.
