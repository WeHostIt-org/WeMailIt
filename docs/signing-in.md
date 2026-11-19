# Signing In

This page is about the **web client**. The desktop app does not have a sign-in page:
it opens the mail window directly after its [first run](first-time-setup.md#desktop-app-first-run).
Administrators: see [Sign-In](sign-in.md) for the server side, limits and settings.

> **Early development.** Signing in with a WeMailIt account (Local Accounts) works.
> Signing in with a mail account (Mailbox Login) or single sign-on is not available yet,
> and after signing in the mail window shows sample mail. See
> [What Works Today](first-time-setup.md#what-works-today).

## The Sign-In Page

When the server is set up and you are not signed in, the web client shows the sign-in
page. What it offers depends on the sign-in methods the administrator turned on during
[First Time Setup](first-time-setup.md):

- **Email Address** and **Password**, when Local Accounts or Mailbox Login is on. If
  both are on, choose the account type above the fields:
  - **Mail Account**: sign in with your mailbox password (Mailbox Login). Not available
    yet: the page says "Mail Account sign-in is not available yet." and **Sign In** does
    nothing.
  - **WeMailIt Account**: sign in with your WeMailIt password (Local Accounts). This is
    chosen for you while Mail Account sign-in is not available.

  Once Mailbox Login works, WeMailIt will pick the likely type from your email address:
  an address at a domain that Mailbox Login allows is a mail account, anything else a
  WeMailIt account.
- **Sign In With …**: one button for each single sign-on provider, named as the
  administrator named it. Not available yet: the buttons are shown greyed out.

Your browser can fill in the email address and password: the fields are marked as a
user name and current password.

## When Sign-In Fails

| Message | What to do |
|---|---|
| Enter your email address. / Enter your password. | Fill in the field; the focus moves to it. |
| The email address or WeMailIt password is not right. | Check both. The password field is cleared. |
| Too many sign-in attempts. Wait …, then try again. | After 5 wrong passwords in a row the account is locked for 30 seconds, then longer after each further failure (up to 15 minutes). **Sign In** stays disabled until the time is up. |
| Signing in with a … is not available on this server yet. | The administrator has turned that method off; use another one. |
| Cannot reach the server. Check your connection and try again. | Check your connection and try again. |

A method or provider the server lists but does not support yet is shown greyed out,
says "Not Available Yet", and does nothing when pressed. **Forgot Password?** is not
available yet either.

## Signing Out

In the mail window, choose your initials at the right end of the top bar. The menu shows
your name and email address; **Sign Out** ends the session on the server and returns to
the sign-in page. A session also ends on its own after 12 hours without activity, and
after 7 days at the latest.

## Administrator Recovery

An administrator always has a WeMailIt password, even when Local Accounts is off for
everyone else, so they can still sign in if single sign-on or the mail server fails.
The recovery page is at `/recovery` on the server (for example
`https://webmail.example.com/recovery`). It is not linked from the sign-in page; the
last step of setup shows the address, so keep it somewhere safe.

The page has the same **Email Address** and **Password** fields. It only signs in
administrators, works even when Local Accounts is off, and gives a short session
(15 minutes without activity, 1 hour at most) to fix the sign-in settings. After 3
wrong attempts it is locked for a minute, then longer. See
[Recovery Sign-In](sign-in.md#recovery-sign-in).
