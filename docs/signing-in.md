# Signing In

This page is about the **web client**. The desktop app does not have a sign-in page:
it opens the mail window directly after its [first run](first-time-setup.md#desktop-app-first-run).
Administrators: see [Sign-In](sign-in.md) for the server side, limits and settings.

> **Early development.** Signing in with a WeMailIt account (Local Accounts) or with
> your mail account (Mailbox Login) or with single sign-on works (single sign-on opens
> mail once you have linked your mailbox in **Settings → Mail Accounts**; see
> [Linking Your Own Mailbox](sign-in.md#linking-your-own-mailbox)). Two-step
> verification with an authenticator app works; passkeys are not available yet. After
> signing in, the mail window shows your own mail, and you can write and send messages
> (see [The Mail Window](mail-window.md)).

## The Sign-In Page

When the server is set up and you are not signed in, the web client shows the sign-in
page: a dark panel about WeMailIt on the left, with a slowly turning field of points
behind it, and the form on the right. The field stands still if your system asks for
reduced motion and while the tab is in the background. In a window 800 pixels wide or
narrower (a phone), or 560 pixels high or less (a phone on its side, a small window),
the panel is left out and the WeMailIt name sits above the form. The
second step (two-step verification) and Administrator Recovery use the same page; the
recovery page says **Administrator Recovery** in amber above its title so it is never
mistaken for the everyday page. While the server checks your password, **Sign In**
reads "Signing In…" with a turning circle (the circle stands still if your system asks
for reduced motion), and a screen reader says that it is signing in. The buttons of the
second step (**Verify**, **Continue** and the others) work the same way.

What the form offers depends on the sign-in methods the administrator turned on during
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

  Capital letters A to Z in the address do not matter. If your address has letters
  outside A to Z (such as `ü`), type them in lower case: `Ünal@example.org` is not
  accepted, `ünal@example.org` is.

  If the server has Mailbox Login turned on but no mail server to check passwords with,
  the page says "Mail Account sign-in is not available yet." and **Sign In** does
  nothing for a Mail Account.
- **Sign In With …**: one button for each single sign-on provider, named as the
  administrator named it. It takes you to the provider (for example your company's
  sign-in page) and back to WeMailIt, signed in. The first time, WeMailIt creates your
  account from the email address the provider gives, unless an account with that
  address already exists: then single sign-on is refused, and you sign in the way you
  did before. If your administrator changed the provider, your link to it is removed and
  single sign-on is refused until they allow you to re-link; then signing in once links
  you again (when a second step is asked, only once you have completed it). The same
  happens if your administrator removed your link by hand. When the provider only lets
  in people an administrator added, your first sign-in works only if they added your
  address (it lapses after 7 days; ask them to add you again); it then creates your
  account. If a second step is asked, your account is ready only once you have finished
  it; if you cancel or leave it, nothing is kept and you can simply sign in again. Single sign-on works only with an email address made of plain ASCII letters,
  digits and symbols. A button is greyed out when the server is not ready for it (the
  administrator has not finished setting it up). People who signed in this way cannot
  open their mail yet, and administrators cannot use it unless the administrator
  allowed it.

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
| Single sign-on did not work. Try again, or ask your administrator for help. | Shown after a single sign-on that did not finish: you cancelled at the provider, took longer than 10 minutes, used an old or second tab, your account there is not allowed here (for example an account with that address already exists in WeMailIt), or the provider could not be reached. The page does not say which, so it reveals nothing about accounts; your administrator can see the reason in the audit log. |

A method or provider the server lists but does not support yet is shown greyed out,
says "Not Available Yet", and does nothing when pressed. **Forgot Password?** is not
available yet either.

## Two-Step Verification

With two-step verification, signing in needs your password **and** a 6-digit code from
an authenticator app on your phone (any app that supports standard time-based codes,
such as Aegis, Google Authenticator, Microsoft Authenticator or 1Password). Codes
change every 30 seconds. WeMailIt never sends codes by text message or email.
Passkeys and security keys are shown as "Not Available Yet".

Your administrator decides who must use it: nobody (the default; you can still turn it on
yourself), administrators only, or everyone. It is asked after a
WeMailIt password and, unless the administrator turned that off, after a Mail Account
password. After single sign-on it is never asked, because your identity
provider asks its own.

### Setting It Up

If it is required for you, the next sign-in after your password shows **Set Up
Two-Step Verification**; you cannot open mail until it is done. Otherwise open
**Account Security** from the menu under your initials and choose to turn it on (you
confirm your password first).

1. Add WeMailIt to your authenticator app: scan the QR code, or type the setup key
   shown under it. The key is shown only on this screen.
2. Enter the code the app shows, and choose **Verify**.
3. **Save Your Recovery Codes**: ten codes such as `ABCDE-FGH23`. Each one signs you in
   once if you lose your phone. Download, print or copy them and keep them somewhere
   safe, then confirm **I Have Saved These Codes**. They are not shown again.

Setting it up at sign-in has to be finished within 15 minutes; after that, sign in
again and start over.

### Signing In With A Code

After your password, **Enter Your Code** asks for the code from the app. You have 5
minutes; after that, sign in again. A code a few seconds old or early still works, but
each code works only once: if the page says the code was already used, wait for the
next one.

- **Trust This Browser For 30 Days**: on your own computer, tick this and WeMailIt does
  not ask for a code in this browser for 30 days (your password is still needed). It is
  not offered if the administrator turned it off, and never on the recovery page.
- **Use A Recovery Code**: type one of your recovery codes instead (capitals, dashes and
  spaces do not matter). It is then used up. If it was your last one, WeMailIt asks you
  to make new codes before you continue.
- After 5 wrong codes or recovery codes in a row, your account waits 30 seconds before
  the next try, then longer after each further wrong code (up to 15 minutes).

If you lost your phone **and** your recovery codes, ask an administrator to reset your
two-step verification (see below).

### Account Security

Open it from the menu under your initials. It shows:

- **Two-Step Verification**: on or off, when it was turned on and last used, and
  whether it is required on this server. **Replace Authenticator App** (for a new
  phone; your recovery codes stay), **Make New Codes** (the old ones stop working; a
  warning shows when 3 or fewer are left), and **Turn Off Two-Step Verification** when
  it is not required for you (this also forgets your trusted browsers). Turning it on
  or replacing the app signs out your other sessions and forgets your trusted browsers.
- **Trusted Browsers**: the browsers that skip the code, with **This Browser** marked.
  Forget them to be asked for a code again.
- **Password**: change your WeMailIt password. This signs out your other sessions and
  forgets your trusted browsers. Mail Account and single sign-on passwords are changed
  at your mail or identity provider.
- **Sessions**: where you are signed in (browser, address, how you signed in, last
  active). Sign out one, or all others.

Some changes ask you to **Confirm It Is You**, but only when you signed in more than 8
hours ago: how you sign in, and, for administrators, opening somebody else's mail and
changing who can sign in. Confirm with a code from your app when two-step verification is
on; otherwise with your WeMailIt password, or, with a Mail Account and no WeMailIt
password, with your mailbox password. If you use single sign-on, a small window opens at
your identity provider: sign in there, and WeMailIt carries on by itself. One
confirmation lasts 8 hours.

Replacing your authenticator app, making new recovery codes and turning two-step
verification off always ask for a code from the app or a recovery code. The full list is
under [Confirm It Is You](sign-in.md#confirm-it-is-you).

### Recovery Sign-In

With two-step verification on, the recovery page also asks for a code or a recovery
code after the password. If an administrator lost both, another administrator can reset
it, or the server owner can run `wemailit-server reset-two-step` (see
[Sign-In](sign-in.md#two-step-verification)).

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
wrong attempts it is locked for a minute, then longer. With two-step verification
on, a code or recovery code is asked after the password, and the browser is never
trusted there. See [Recovery Sign-In](sign-in.md#recovery-sign-in).
