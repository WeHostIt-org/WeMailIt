# Linking The Desktop App To A WeMailIt Server

The WeMailIt desktop app works on its own: it reads and sends your mail directly with
your mail server, and nothing else is needed. If your organisation runs a WeMailIt
server, your administrator may ask you to **link** the app to it. This page explains
what linking does, what your administrator can and cannot see or do, and the lock
screens you may meet.

The technical contract between the app and the server is in
[Linking The Desktop App To A Server](desktop-link.md).

## Before You Link

Linking cannot be undone from your computer. Read this first:

- **Only your administrator can unlink the app.** There is no Unlink button in the app.
- **What your administrator sees:** the computer's name, its Windows version (for
  example Windows 11), the WeMailIt version, when the app last checked in and how many mail
  accounts the app has. Not the accounts' addresses, and never your mail, contacts or
  calendar.
- **What your administrator can do:** lock the app or unlink it. They cannot delete
  anything on your computer. A locked app keeps your mail on the computer, locked, not
  deleted.
- **Check-ins:** the app checks in with the server when it starts and every 5 minutes.
  If it cannot reach the server for 7 days (your administrator's server may use another
  limit), it locks itself until it reaches the server again.
- **Your mail still goes directly** between your computer and your mail server. The
  WeMailIt server does not read it, and the app never acts as a server.
- **The honest limit:** linking does not encrypt the files on your computer. Someone
  who can use your Windows account could install WeMailIt again without the link.
  Linking lets your administrator lock the app; it is not a lock on the files.

## Link The App

You can link in step 3 of the app's First Time Setup (choose **Link To A WeMailIt
Server**, type the address and press **Check Server**, then go on from step 4 below), or
at any time later:

1. Open **Settings** (the last button in the row under **New Message**) and choose **WeMailIt Server**.
2. Press **Link To A WeMailIt Server**.
3. Type the **Server Address** your administrator gave you, for example
   `webmail.example.com`, and press **Continue**. Only `https` is used; an address
   with a user name, a password or a path is refused. The app shows the address back
   exactly as it will use it.
4. Read **Linking Cannot Be Undone From This Computer**, tick **I Understand That Only
   My Administrator Can Unlink This App** and press **Link And Sign In**.
5. A separate WeMailIt window, **Link To A WeMailIt Server**, names the server once
   more. Press **Link This App** only if it is the address your administrator gave you;
   **Cancel** sends nothing.
6. Your browser opens the server's page, and the app shows a code such as `K7Q-4MX`
   under **Type This Code In Your Browser**. Sign in on the page as usual (your
   password, two-step verification or single sign-on), type the code from the app and
   press **Link This App**.

   Only type the code on the page your browser opened just now. The code works once,
   for 10 minutes. If no page opened, press **Open The Browser Again**, or go to the
   address shown under the code. **Cancel** stops waiting; nothing is linked.
7. The app shows **Linked**. If the browser page was cancelled, the code was typed
   wrong five times, or the 10 minutes passed, the app says so and nothing is linked;
   you can start again.

The app never sees your WeMailIt password. It keeps its own sign-in (the device token)
in Windows Credential Manager, like your mail passwords, and never in a file.

## While Linked

**Settings → WeMailIt Server** shows a read-only view: the **Server**, **Signed In As**,
**Linked Since** and the **Last Check-In**, with "Only your administrator can unlink
this app." **Check Now** checks in at once and says what it found. Under it, **Your
WeMailIt Account** opens your Mail Accounts and Sign-In Methods in your browser (see
[Your WeMailIt Account Settings](#your-wemailit-account-settings)).

If the app cannot reach the server, the page says **Cannot Reach The Server** and since
when. Once it has been without the server for 4 days (when the limit is 7 days), the
status bar at the bottom of the window counts down to the lock, for example **Locks In
2 Days And 4 Hours**, with **Try Again** beside it; hover over it for the date. Each
check-in that reaches the server starts the count again.

If the server answers but is busy for a moment, the page says **Server Busy** instead,
with "The Server Is Busy. The server is busy right now. Wait a moment and try again."
Nothing changes: the app stays linked, keeps its sign-in and tries again by itself after
a few seconds, and **Try Again** works as usual. The same line is shown if the server is
busy while you link the app or sign in again; press the button again in a moment.

Changing the computer's date does not stop the count: the app measures the time it was
running with a clock that cannot be set, and a date set back adds nothing. Time while
the app is closed is counted by the computer's date, so a date set back while the app
was closed is not counted; what was already counted is kept.

## The Lock Screens

While the app is locked it shows only the lock screen: no mail, contacts or calendar,
and the app itself refuses to open them. Every lock screen says that your mail stays on
the computer, locked, not deleted, and shows the server, who the app is linked for and
the last check-in. **Contact Your Administrator** shows the administrator address the
server gave, if any. A message you were writing when the lock came is kept, out of
sight, and is there again when the app unlocks. Open sheets and notes are hidden too,
and reminders stay silent until the app unlocks. A message that was already being sent
when the lock came still goes out; nothing new can be sent until the app unlocks.

| Screen | Why | The way out |
|---|---|---|
| **This App Has Been Locked By Your Administrator** | Your administrator locked this app | Your administrator unlocks it; press **Try Again** afterwards |
| **Your Account Has Been Blocked** | Your administrator blocked your WeMailIt account | Your administrator unblocks you; you may then be asked to sign in again |
| **Sign In Again To Keep Using This App** | Your account was blocked and allowed again | **Sign In Again**: your browser opens and you type the code the app shows, as when linking |
| **This App Needs To Reach Your WeMailIt Server** | The app was without the server for the offline limit (7 days) | Connect the computer and press **Try Again**: it unlocks as soon as it reaches the server |
| **Your WeMailIt Server No Longer Knows This App** | The server did not accept the app's sign-in (for example its data was reset, or Sign In Again was done on another copy of the app) | **Link Again** to the same server |
| **Checking This App With Your WeMailIt Server** | The app could not confirm its link on this computer (for example its saved settings were changed or could not be read) | Connect the computer and press **Try Again**: it unlocks as soon as the server answers |

If the app's own sign-in was removed from Windows Credential Manager while your
administrator's lock or a block was on, the lock screen says the link is lost as well.
There is no Link Again then: your administrator must unlock the app, or the app must be
set up again.

## When Your Administrator Unlinks The App

At its next check-in the app goes back to standalone use: it forgets the server and its
sign-in, and **Settings → WeMailIt Server** says "Your Administrator Unlinked This App
on …. Your mail and mail accounts stay on this computer and keep working." You can link
it again later.

## Your WeMailIt Account Settings

The app's link only lets it check in with the server; it is not a WeMailIt sign-in for
your account settings. **Mail Accounts** (link your mailbox, replace its saved password or
unlink it) and **Sign-In Methods** (how you sign in, linking single sign-on) stay on the
WeMailIt server's own pages. The desktop app shows nothing of them; it opens them for you.

While the app is linked, **Settings → WeMailIt Server** has a second card under **Linked**:
**Your WeMailIt Account**, with a row for **Mail Accounts** and one for **Sign-In Methods**,
each with **Open In Your Browser**. Pressing it opens that page of your linked server in
your usual browser, for example `https://webmail.example.com/settings/mail-accounts`. Sign
in there if you are asked to (as on the web: password, two-step verification or single
sign-on); the page you chose opens afterwards. The app gives the browser nothing but the
address: no sign-in, no token, no code.

- **Opened In Your Browser** under the row means the app handed the address to your
  browser. It cannot tell whether the page loaded.
- **Your Browser Could Not Be Opened** shows the full address as plain text. Select it, or
  press **Copy Address**, and paste it into your browser yourself; or press **Try Again**.
  The address is your server's public address and a fixed page, nothing secret. It is also
  shown when Windows has not answered within 5 seconds (for example while it asks which
  program should open web pages); if a page opens after all, you can ignore the box.
- While the app waits for Windows, the row says **Opening…** and the button does nothing
  until the answer comes.
- The app only ever opens these two pages of the server it is linked to. It never takes
  an address from a mail or a web page for them. An address the app would not open itself
  (anything but `https`) is not offered for copying either: the row then only says the
  app cannot open the server's address.
- If the app **cannot reach the server**, the card says so and the buttons still work:
  your browser may reach the server when the app cannot.
- The card is not shown while the app is standalone, and not on the lock screens: a
  locked app shows only the lock screen.

## What Your Administrator Cannot Do

- Read your mail, contacts or calendar through the app, or see your mail accounts'
  addresses.
- Delete anything on your computer, or wipe the app.
- Reach an app that never comes online again, or one installed again as standalone.
