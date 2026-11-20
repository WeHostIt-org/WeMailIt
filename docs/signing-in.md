# Signing In

This page is about the **web client**. The desktop app does not have a sign-in page:
it opens the mail window directly after its [first run](first-time-setup.md#desktop-app-first-run).
Administrators: see [Sign-In](sign-in.md) for the server side, limits and settings.

> **Early development.** Signing in with a WeMailIt account (Local Accounts) or with
> your mail account (Mailbox Login) works; single sign-on is not available yet. After
> signing in, the mail window shows your own mail, and you can write and send messages
> (see [The Mail Window](mail-window.md)).

## The Sign-In Page

When the server is set up and you are not signed in, the web client shows the sign-in
page. What it offers depends on the sign-in methods the administrator turned on during
[First Time Setup](first-time-setup.md):

- **Email Address** and **Password**, when Local Accounts or Mailbox Login is on. If
  both are on, choose the account type above the fields:
  - **Mail Account**: sign in with your mailbox address and the password of your
    mailbox (Mailbox Login). WeMailIt asks the mail server whether the password is right;
    it does not keep a WeMailIt password for you. The first time, this creates your
    WeMailIt account and, if the administrator allows it, adds your mailbox so you can
    read your mail right away.
  - **WeMailIt Account**: sign in with your WeMailIt password (Local Accounts).
    Administrators always use this: an administrator cannot sign in with a Mail Account.

  WeMailIt picks the likely type from your email address: an address at a domain that
  Mailbox Login allows is a mail account, anything else a WeMailIt account. You can
  change it. WeMailIt only checks the type you chose: a mailbox password is never tried
  as a WeMailIt password, or the other way round.

  If the server has Mailbox Login turned on but no mail server to check passwords with,
  the page says "Mail Account sign-in is not available yet." and **Sign In** does
  nothing for a Mail Account.
- **Sign In With …**: one button for each single sign-on provider, named as the
  administrator named it. Not available yet: the buttons are shown greyed out.

Your browser can fill in the email address and password: the fields are marked as a
user name and current password.

## When Sign-In Fails

| Message | What to do |
|---|---|
| Enter your email address. / Enter your password. | Fill in the field; the focus moves to it. |
| The email address or WeMailIt password is not right. | Check both. The password field is cleared. |
| The email address or mailbox password is not right. | Check both, and that **Mail Account** is the right type. WeMailIt gives this same answer for every Mail Account problem (wrong password, an address the server does not allow, an administrator address, the mail server not answering), so it does not reveal which accounts exist. If you are sure the password is right, the mail server may be unreachable: try again later or ask your administrator. When the mail server is down, the attempt does not count towards the lock below; when it took the password and then did not answer, it does. |
| Too many sign-in attempts. Wait …, then try again. | After 5 wrong passwords in a row the account is locked for 30 seconds, then longer after each further failure (up to 15 minutes). **Sign In** stays disabled until the time is up. Mail Account sign-ins count the same way, and are refused before the mail server is asked. |
| Signing in with a … is not available on this server yet. | The administrator has turned that method off; use another one. |
| Cannot reach the server. Check your connection and try again. | Check your connection and try again. |

A method or provider the server lists but does not support yet is shown greyed out,
says "Not Available Yet", and does nothing when pressed. **Forgot Password?** is not
available yet either.

## When Your Mailbox Password Changes

If you signed in with a Mail Account and later change your mailbox password (for
example in Mailcow), your current WeMailIt session keeps working until WeMailIt next
talks to the mail server with the old password, at the next Sync or when a message is
opened. The mail server then refuses it, and WeMailIt deletes the saved password and
signs you out of the Mail Account sessions started before it was saved. Sign in again
with the new password. If you already signed in again with the new password, that
session and the new password are kept. A session started with a WeMailIt password is
not ended; Sync then says the mail server no longer accepts the saved password.

## When the Mail Server Changes

A Mail Account session only shows mail from the mail server that checked your password,
and sends only from mailboxes at that server. If the administrator changes the mail
server (or the server that checks Mail Account passwords), every Mail Account session
ends and the saved mailbox passwords are deleted: sign in again. Mail synced from the
old mail server is no longer shown in a Mail Account session checked by another server,
and nothing can be sent from a mailbox at the old server any more. A session started
with your WeMailIt password still shows those mailboxes, but cannot sync or send from
them.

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
(15 minutes without activity, 1 hour at most) to fix the sign-in settings. A recovery
session cannot open mail: the mail window says so. It also cannot change the mail
server or Mail Account sign-in (except turning Mail Account sign-in off); sign in
normally for that. After 3
wrong attempts it is locked for a minute, then longer. See
[Recovery Sign-In](sign-in.md#recovery-sign-in).
