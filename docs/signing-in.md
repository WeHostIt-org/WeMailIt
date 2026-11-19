# Signing In

This page is about the **web client**. The desktop app does not have a sign-in page:
it opens the mail window directly after its [first run](first-time-setup.md#desktop-app-first-run).

> **Early development.** The sign-in page is built, but the WeMailIt server does not
> offer sign-in yet (`/api/v1/auth/…`). Until it does, the web client shows **Cannot
> Reach The Server** instead. See [First Time Setup](first-time-setup.md#what-works-today).

## The Sign-In Page

When the server is set up and you are not signed in, the web client shows the sign-in
page. What it offers depends on the sign-in methods the administrator turned on during
[First Time Setup](first-time-setup.md):

- **Email Address** and **Password**, when Local Accounts or Mailbox Login is on. If
  both are on, choose the account type above the fields:
  - **Mail Account**: sign in with your mailbox password (Mailbox Login).
  - **WeMailIt Account**: sign in with your WeMailIt password (Local Accounts).

  WeMailIt picks the likely type from your email address: an address at a domain that
  Mailbox Login allows is a mail account, anything else a WeMailIt account. The hint
  under the field says which it chose; pick the other one if it guessed wrong.
- **Sign In With …**: one button for each single sign-on provider, named as the
  administrator named it. It takes you to the provider and back.

Your browser can fill in the email address and password: the fields are marked as a
user name and current password.

## When Sign-In Fails

| Message | What to do |
|---|---|
| Enter your email address. / Enter your password. | Fill in the field; the focus moves to it. |
| The email address or mailbox password is not right. | Check both, or choose WeMailIt Account if you have a WeMailIt password. The password field is cleared. |
| The email address or WeMailIt password is not right. | Check both, or choose Mail Account if you sign in with your mailbox password. |
| Too many sign-in attempts. Wait …, then try again. | The server is slowing down guessing. **Sign In** stays disabled until the time is up. |
| Signing in with a … is not available on this server yet. | The server does not support that method yet; use another one. |
| Cannot reach the server. | Check your connection and try again. |

A method or provider the server lists but does not support yet is shown greyed out,
says "Not Available Yet", and does nothing when pressed. **Forgot Password?** is not
available yet either.

## Signing Out

In the mail window, choose your initials at the right end of the top bar. The menu shows
your name and email address; **Sign Out** ends the session on the server and returns to
the sign-in page.

## Administrator Recovery

The first administrator always has a local password, even when Local Accounts is off for
everyone else, so they can still sign in if single sign-on or the mail server fails.
Setup shows the recovery address, `/recovery` on the server; keep it somewhere safe. The
recovery page itself comes with the server side of sign-in.
