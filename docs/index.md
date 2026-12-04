# WeMailIt Documentation

WeMailIt is an email client for Windows, Linux and the web, built for Mailcow servers.

> **Early development.** Today a WeMailIt web server can be set up in the browser.
> People sign in with a WeMailIt account, with their mail account (Mailbox Login) or
> with single sign-on (which opens mail once they link their mailbox in Settings → Mail Accounts),
> with two-step verification (an authenticator app code) where required; the
> web client then shows **their own mail**, synced by the server every few minutes while they use it and when they press Sync,
> they can **search it**, **download attachments**, **write, reply to and forward messages**,
> and **archive, delete (move to Trash) and flag** conversations. The desktop app adds your
> mail account in First Time Setup or in Settings → Accounts, and its mail window reads
> (formatted messages included), searches, syncs (by itself every few minutes, and when you press Sync), flags, moves and
> sends with its embedded engine, and saves attachments where you choose. Links in
> messages open in your default browser or mail program.

## Pages

- [The Mail Window](mail-window.md): layout, reading and searching your mail, Sync,
  archiving, deleting and flagging, writing and sending messages, theme and density,
  keyboard shortcuts.
- [Install](install.md): run the web client with Docker, or build the desktop app.
- [First Time Setup](first-time-setup.md): the setup code, the web setup wizard for a new
  server, the desktop app's first run, and its Settings → Accounts.
- [Linking The Desktop App To A WeMailIt Server](desktop-server-link.md): Settings →
  WeMailIt Server, what your administrator can and cannot see or do, the lock screens,
  and going back to standalone use.
- [Signing In](signing-in.md): the web client's sign-in page, signing out, and the
  administrator recovery page; two-step verification and Account Security.
- [Sign-In Administration](sign-in.md): sign-in methods, sessions, the administrator
  recovery sign-in, two-step verification policy and resets, single sign-on providers, links, re-link and added people, the master key, and backing up the server data.
- [Mail sync](mail-sync.md): what the mail engine's IMAP sync supports today, and what
  it does not.
- [Sending mail](sending.md): what happens when you send (SMTP, attachments, Bcc, the
  Sent folder, limits, results), and what is not supported yet.
- [Contacts](contacts.md): the Contacts window (your address books on the mail
  server), adding, changing and deleting contacts, Recently Deleted, export, lists,
  finding duplicates and merging them, syncing, suggestions in To/Cc/Bcc and Recently Written To, the
  sender's card, saved names and look-alike senders, and what is not supported yet.
- [Calendar](calendar.md): the Calendar window (your calendars on the mail server):
  adding, changing and deleting events, reminders, Settings → Calendar, finding them, Day, Work Week, Week, Month and Agenda, show and hide, the
  details, time zones, keys, syncing, the phone, and what is not supported yet.
- [Filters](filters.md): rules that sort new mail on your mail server, Settings →
  Filters, conditions and actions, order and Stop, forwarding, rules made elsewhere
  (read only), and when the mail server has no filter service.
- [Releases](releases.md): what a release contains (the web client image and its tags,
  the Windows desktop app, release notes, source code), when one is made, and how to
  use it.
- [Development](development.md): set up a development environment, run checks,
  update the API contract.

## What Works Today

| Feature | Status |
|---|---|
| Web client in Docker (mail window, health check) | Available |
| Installing the web client as an app on a phone or computer (see [Install](install.md#install-wemailit-on-your-phone-or-computer)) | Available; offline mail and new-mail notifications planned |
| Web server setup wizard, sign-in with local accounts, sign-out, administrator recovery sign-in (see [Sign-In](sign-in.md)) | Available |
| Mailbox Login: sign in with your mail account, mailbox added automatically (see [Sign-In](sign-in.md#mailbox-login)) | Available |
| Administrator settings | Two-step verification and single sign-on (change or remove the provider, remove one link, re-link, add people) have pages (Administration); the rest is API only |
| Two-step verification in the web client: authenticator app codes, recovery codes, trusted browsers, Account Security, administrator policy and resets (see [Signing In](signing-in.md#two-step-verification) and [Sign-In](sign-in.md#two-step-verification)) | Available |
| Passkeys and security keys | Planned |
| Self-registration | Planned (settings can be saved) |
| Single Sign-On (OpenID Connect) sign-in (see [Sign-In](sign-in.md#single-sign-on)); mail for single sign-on sessions | Sign-in available; mail planned |
| Desktop app on Windows (first run, accounts, mail window) | Builds from source |
| Desktop app on Linux | Not yet tested |
| Linking the desktop app to a WeMailIt server: the code typed in the browser, check-ins, lock screens, the offline lock, Sign In Again, unlinking (see [Linking The Desktop App](desktop-server-link.md)) | Available; standalone use stays the default |
| Mail window: folders, threaded list, reading pane, theme, density | Available |
| Reading your own mail in the web client (Sync, and background sync every few minutes; see [The Mail Window](mail-window.md)) | Available |
| Formatted (HTML) messages in the web client, sanitised by the server and shown in a sandboxed frame, remote images blocked (see [The Mail Window](mail-window.md#your-mail-in-the-web-client)) | Available; a plain-text switch planned |
| Load Images: one message's remote pictures, fetched by the server (web) or your computer (desktop), never in Junk (see [Loading Remote Images](mail-window.md#loading-remote-images)) | Available |
| Always Load From a sender your own Mailcow server confirmed (one DMARC pass for the From domain), Mailcow accounts only, never in Junk, Sent or Drafts, listed with Remove in Settings → Mail (see [Always Load From A Sender](mail-window.md#always-load-from-a-sender)) | Available |
| Pictures sent inside a message: Pictures In This Message under it, Show Large Pictures, Show Pictures Sent Inside in Junk, the viewer, Save Picture and Save All (a ZIP on the web, a folder on the desktop) (see [Pictures Sent Inside A Message](mail-window.md#pictures-sent-inside-a-message)) | Available; pictures in what you write planned |
| Formatted (HTML) messages in the desktop app, sanitised on your computer, same frame, remote images blocked until Load Images; links open in your default browser or mail program (see [The Mail Window](mail-window.md#your-mail-in-the-desktop-app)) | Available |
| Saving attachments in the desktop app with its Save dialog, up to 40 MB each (see [The Mail Window](mail-window.md#your-mail-in-the-desktop-app)) | Available; Save All and previews planned |
| Searching your synced mail in the web client (see [The Mail Window](mail-window.md#searching)) | Available; searching on the mail server and advanced search planned |
| Downloading attachments in the web client, up to 40 MB each (see [The Mail Window](mail-window.md#your-mail-in-the-web-client)) | Available; Save All and previews planned |
| Mail sync from IMAP servers (see [Mail sync](mail-sync.md)) | Available in the web server and the desktop app (when you press Sync, and in the background every 5, 15 or 30 minutes or only on Sync, as chosen in Settings → Mail; the window shows the next sync and reloads by itself; see [Background Sync](mail-sync.md#background-sync)) |
| Reading real mail in the desktop app | Available: add the account in First Time Setup or Settings → Accounts (see [First Time Setup](first-time-setup.md#desktop-app-accounts)) |
| Desktop accounts: add (both servers checked, nothing sent), change password, Server Settings, remove; Password Needed kept across restarts and shown on the sync chip | Available |
| Sending mail over SMTP, with a copy in Sent (see [Sending mail](sending.md)) | Available in the web server |
| Writing, replying and forwarding in the web client (see [The Mail Window](mail-window.md#writing-and-sending)) | Available |
| Archive, Delete (move to Trash; nothing is deleted permanently), Flag and marking read in the web client (see [The Mail Window](mail-window.md#changing-mail)) | Available; Move To, Mark Unread, Junk and choosing several conversations planned (the server API can already move to any folder, mark unread and mark as junk) |
| Drafts saved on the server, forwarding the original's attachments | Planned |
| Writing and sending in the desktop app | Available |
| Filters: rules kept on the mail server over ManageSieve, in Settings → Filters (see [Filters](filters.md)) | Available when the mail server offers ManageSieve on port 4190; rules made elsewhere are shown read only |
| Vacation replies (out of office), kept on the mail server with the filters, in Settings → Vacation Reply (see [Vacation Reply](vacation-reply.md)) | Available when the mail server offers ManageSieve with Sieve `vacation`; dates need `date` and `relational`; replies made elsewhere are shown read only |
| Contacts (SOGo CardDAV): the Contacts window, suggestions from contacts and Recently Written To, the sender's card, saved names and the look-alike check (see [Contacts](contacts.md)) | Available: synced when you open Contacts or press Sync; adding, editing, deleting (kept 30 days under Recently Deleted), Add To Contacts, Copy To My Contacts and export; lists (making and changing them); Find Duplicates and merging (with Undo for 30 days); the directory planned |
| Calendars (SOGo CalDAV): the Calendar window with Day, Work Week, Week, Month and Agenda, show and hide, event details (see [Calendar](calendar.md)) | Available after Find Calendars: new events, editing and deleting (one day or the whole series, kept 30 days under Recently Deleted), reminders while WeMailIt is open and Settings → Calendar; meetings and answering invitations planned |
| Mailcow Control for administrators, in Administration → Mailcow: overview, mailboxes, aliases, app passwords, quarantine, domains, mail queue and logs through Mailcow's API; nothing is deleted from WeMailIt (see [Install](install.md#mailcow-control)) | Available in the web client; showing Mailcow mailboxes on People planned |
| Account setup from an email address (Mailcow autoconfig; see [Development](development.md#account-setup-from-an-email-address)) | Planned on screen: the lookup is built in the mail engine, the screens wait for the mockup `design/mockups/account-setup-from-address.html` |
