# WeMailIt Documentation

WeMailIt is an email client for Windows, Linux and the web, built for Mailcow servers.

> **Early development.** Today a WeMailIt web server can be set up in the browser and
> keeps its data in PostgreSQL 18. People sign in with a WeMailIt account, with their
> mail account (Mailbox Login) or with single sign-on (which opens mail once they link
> their mailbox in Settings → Mail Accounts), with two-step verification (an
> authenticator app code) where required; the web client then shows **their own
> mail**, synced by the server in the background and when they press Sync. They can
> **search it**, **download attachments**, **write, reply to and forward messages**
> (drafts are saved on the mail server), **archive, delete (move to Trash), junk, move,
> mark and flag** conversations, and use their **contacts**, **calendars**, **filters**
> and **vacation reply** on the mail server. Administrators manage **people**, **linked
> desktop apps** and **Mailcow**. The desktop app adds your mail account in First Time
> Setup or in Settings → Accounts, and its mail window reads (formatted messages
> included), searches, syncs (by itself every few minutes, and when you press Sync),
> changes and sends with its embedded engine, and saves attachments where you choose.
> Links in messages open in your default browser or mail program. Nothing has been
> tried against a real Mailcow server yet: the automated tests use fake servers.

## Pages

- [The Mail Window](mail-window.md): layout, reading and searching your mail, Sync,
  archiving, deleting, moving and flagging, writing and sending messages, theme and
  density, keyboard shortcuts.
- [Searching Your Mail](search.md): where a search looks, filters and typed shortcuts,
  results, saved and recent searches, Search On The Mail Server.
- [Install](install.md): run the web client with Docker and PostgreSQL, upgrade an
  older install, Mailcow Control, People and linked desktop apps, or build the desktop
  app.
- [First Time Setup](first-time-setup.md): the setup code, the web setup wizard for a new
  server, the desktop app's first run, and its Settings → Accounts.
- [Linking The Desktop App To A WeMailIt Server](desktop-server-link.md): Settings →
  WeMailIt Server, what your administrator can and cannot see or do, the lock screens,
  and going back to standalone use.
- [Signing In](signing-in.md): the web client's sign-in page, signing out, and the
  administrator recovery page; two-step verification and Account Security.
- [Sign-In Administration](sign-in.md): sign-in methods, sessions, the administrator
  recovery sign-in, two-step verification policy and resets, single sign-on providers, links, re-link and added people, linking your own mailbox, the master key, and backing up the server data.
- [Mail sync](mail-sync.md): what the mail engine's IMAP sync supports today, and what
  it does not.
- [Sending mail](sending.md): what happens when you send (SMTP, attachments, Bcc, the
  Sent folder, limits, results), drafts on the mail server, and what is not supported
  yet.
- [Contacts](contacts.md): the Contacts window (your address books on the mail
  server), adding, changing and deleting contacts, Recently Deleted, export, lists,
  finding duplicates and merging them, syncing, suggestions in To/Cc/Bcc and Recently Written To, the
  sender's card, saved names and look-alike senders, and what is not supported yet.
- [Calendar](calendar.md): the Calendar window (your calendars on the mail server):
  adding, changing, moving and deleting events, meetings and invitations, the Scheduling
  Assistant, subscribed calendars and calendar files, reminders, Settings → Calendar,
  finding them, Day, Work Week, Week, Month and Agenda, show and hide, the details, time
  zones, keys, syncing, the phone, and what is not supported yet.
- [Filters](filters.md): rules that sort new mail on your mail server, Settings →
  Filters, conditions and actions, order and Stop, forwarding, rules made elsewhere
  (read only), and when the mail server has no filter service.
- [Vacation Reply](vacation-reply.md): an out-of-office answer sent by your mail
  server, in Settings → Vacation Reply.
- [Signatures And Templates](signatures-templates.md): Settings → Signatures (which
  signature goes where, pictures, the "-- " line), Settings → Templates (subject, files,
  placeholders), the Signature and Templates menus in the composer, Recently Removed,
  limits, and where they are kept.
- [Send Later And Snooze](send-later-snooze.md): scheduling a message, the Scheduled and
  Snoozed views, Held For Your Check, snoozing mail into a Snoozed folder, and the
  administrator's switch.
- [Releases](releases.md): what a release contains (the web client image and its tags,
  the Windows desktop app, release notes, source code), when one is made, and how to
  use it.
- [Testing With Your Mailcow](testing-with-your-mailcow.md): a list of tests to run by
  hand against your own Mailcow and SOGo, with a results table to send back; several
  features wait for these answers.
- [Development](development.md): set up a development environment, run checks,
  update the API contract.

## What Works Today

"Available" means built and checked by the project's automated tests, which use fake
mail, calendar and Mailcow servers. Nothing has been tried against a real Mailcow
server yet; [Testing With Your Mailcow](testing-with-your-mailcow.md) lists the tests to
run by hand.

| Feature | Status |
|---|---|
| Web client in Docker (mail window, health check), with PostgreSQL 18 for all of the server's data (see [Install: Database](install.md#database)) | Available |
| Upgrading an older install: its `server.db` and `mail.db` are imported into PostgreSQL by themselves at the first start (see [Upgrading To PostgreSQL](install.md#upgrading-to-postgresql)) | Available |
| Installing the web client as an app on a phone or computer (see [Install](install.md#install-wemailit-on-your-phone-or-computer)) | Available; offline mail and new-mail notifications planned |
| Web server setup wizard with Mailcow Detect Settings, sign-in with local accounts, sign-out, administrator recovery sign-in (see [First Time Setup](first-time-setup.md#detect-settings) and [Sign-In](sign-in.md)) | Available |
| Mailbox Login: sign in with your mail account, mailbox added automatically (see [Sign-In](sign-in.md#mailbox-login)) | Available |
| Two-step verification in the web client: authenticator app codes, recovery codes, trusted browsers, Account Security, administrator policy and resets (see [Signing In](signing-in.md#two-step-verification) and [Sign-In](sign-in.md#two-step-verification)) | Available |
| Passkeys and security keys: sign in with a passkey, a key as the second step, Sign-In Methods, administrator settings and removal (see [Passkeys And Security Keys](sign-in.md#passkeys-and-security-keys)) | Available in the web client; desktop app not included |
| Self-registration | Planned (settings can be saved) |
| Night Field, the app's look: the sign-in page's field of points behind the window, a large headline, and folders and modules in one dark side column; dark and light | Available |
| More themes to choose from: Magenta Post, Pixel Depot, Letter Room, Route Lines, Sorting Room and Graphite Workspace (with an optional column table for the message list) | Planned |
| Single Sign-On (OpenID Connect) sign-in (see [Sign-In](sign-in.md#single-sign-on)); mail for single sign-on sessions | Sign-in available; mail opens once the person has linked a mailbox (see [Whose Mail A Session Opens](sign-in.md#whose-mail-a-session-opens)); mail without a linked mailbox planned |
| Settings → Mail Accounts: Link Mailbox, Replace Password, Unlink Mailbox (see [Linking Your Own Mailbox](sign-in.md#linking-your-own-mailbox)); Settings → Sign-In Methods: linking single sign-on yourself (see [Linking Single Sign-On Yourself](sign-in.md#linking-single-sign-on-yourself)) | Available in the web client; one mailbox per person (Add Another Mailbox planned) |
| Administration → People: everyone with a sign-in, Block Person and Unblock Person (optionally blocking sign-in in Mailcow too), Reset WeMailIt Password with a one-time link, Add Person From Mailbox, the Mailcow state of each person (see [People And Linked Desktop Apps](install.md#people-and-linked-desktop-apps)) | Available in the web client; people are never deleted |
| Administration → Devices: linked desktop apps, Lock Device, Unlock Device, Unlink Device (see [People And Linked Desktop Apps](install.md#people-and-linked-desktop-apps)) | Available in the web client |
| Administration → Two-Step Verification and Single Sign-On (change, test or remove the provider, set its administrators group, remove one link, re-link, add people) (see [The Single Sign-On Page](sign-in.md#the-single-sign-on-page)) | Available; Add Another Provider planned |
| Other administrator settings: general settings, sign-in methods, the mail server, the audit log (see [Administrator Settings And Audit Log](sign-in.md#administrator-settings-and-audit-log)) | API only; no page yet |
| Mailcow Control for administrators, in Administration → Mailcow: overview, mailboxes, aliases, app passwords, quarantine, domains, mail queue and logs through Mailcow's API; nothing is deleted from WeMailIt (see [Install](install.md#mailcow-control)); Link To Me, to open a mailbox without its password (see [Link To Me](install.md#link-to-me)); Shared Mailboxes, for several people in one mailbox (see [Shared Mailboxes](install.md#shared-mailboxes)) | Available in the web client |
| Desktop app on Windows (first run, accounts, mail window) | Builds from source; a release carries it as a zip (see [Releases](releases.md)); no installer yet |
| Desktop app on Linux | Not yet tested |
| Linking the desktop app to a WeMailIt server: in step 3 of First Time Setup or in Settings → WeMailIt Server, the code typed in the browser, check-ins, lock screens, the offline lock, Sign In Again, unlinking (see [Linking The Desktop App](desktop-server-link.md)) | Available; standalone use stays the default |
| Your WeMailIt Account in the linked desktop app: Open In Your Browser for Mail Accounts and Sign-In Methods (see [Your WeMailIt Account Settings](desktop-server-link.md#your-wemailit-account-settings)) | Available |
| Mail window: folders, threaded list, reading pane, theme, density, phone and narrow windows | Available |
| Reading your own mail in the web client (Sync, and background sync every few minutes; see [The Mail Window](mail-window.md)) | Available |
| Formatted (HTML) messages in the web client, sanitised by the server and shown in a sandboxed frame, remote images blocked (see [The Mail Window](mail-window.md#your-mail-in-the-web-client)) | Available; a plain-text switch planned |
| Load Images: one message's remote pictures, fetched by the server (web) or your computer (desktop), never in Junk (see [Loading Remote Images](mail-window.md#loading-remote-images)) | Available |
| Always Load From a sender your own Mailcow server confirmed (one DMARC pass for the From domain), Mailcow accounts only, never in Junk, Sent or Drafts, listed with Remove in Settings → Mail (see [Always Load From A Sender](mail-window.md#always-load-from-a-sender)) | Available |
| Pictures sent inside a message: Pictures In This Message under it, Show Large Pictures, Show Pictures Sent Inside in Junk, the viewer, Save Picture and Save All (a ZIP on the web, a folder on the desktop) (see [Pictures Sent Inside A Message](mail-window.md#pictures-sent-inside-a-message)) | Available |
| Pictures in the text of a message you write: Insert Picture, pasting, dragging, Make It Smaller, location and camera details removed (see [Pictures In The Text](mail-window.md#pictures-in-the-text)) | Available |
| Formatted (HTML) messages in the desktop app, sanitised on your computer, same frame, remote images blocked until Load Images; links open in your default browser or mail program (see [The Mail Window](mail-window.md#your-mail-in-the-desktop-app)) | Available |
| Saving attachments in the desktop app with its Save dialog, up to 40 MB each, or all of them into a folder with Save All (see [The Mail Window](mail-window.md#your-mail-in-the-desktop-app)) | Save All available; previews planned |
| Searching your synced mail in the web client (see [The Mail Window](mail-window.md#searching)) | Available; searching on the mail server and advanced search planned |
| Downloading attachments in the web client, up to 40 MB each, or all of them as one ZIP file with Save All (see [The Mail Window](mail-window.md#your-mail-in-the-web-client)) | Save All available; previews planned |
| Mail sync from IMAP servers (see [Mail sync](mail-sync.md)) | Available in the web server and the desktop app (when you press Sync, and in the background every 5, 15 or 30 minutes or only on Sync, as chosen in Settings → Mail; new Inbox mail at once where the server offers IMAP IDLE; the window shows the next sync and reloads by itself; see [Background Sync](mail-sync.md#background-sync)) |
| Reading real mail in the desktop app | Available: add the account in First Time Setup or Settings → Accounts (see [First Time Setup](first-time-setup.md#desktop-app-accounts)) |
| Desktop accounts: add (both servers checked, nothing sent), change password, Server Settings, remove; Password Needed kept across restarts and shown on the sync chip | Available |
| Sending mail over SMTP, with a copy in Sent (see [Sending mail](sending.md)) | Available in the web server and the desktop app |
| Writing, replying and forwarding, with the original's attachments on a forward (see [The Mail Window](mail-window.md#writing-and-sending)) | Available in the web client and the desktop app |
| Archive, Delete (move to Trash; nothing is deleted permanently), Junk and Not Junk, Move To (with Recent Folders and nested folders), Mark Read and Mark Unread, Flag, on one conversation or several chosen at once, from the toolbar, the right-click menu or the keyboard, and Undo of the last change (Z) (see [Changing Mail](mail-window.md#changing-mail) and [Undo](mail-window.md#undo)) | Available |
| Tags: one list of up to 20 tags for all your accounts, kept on the mail as IMAP keywords that Thunderbird and SOGo see; Tag (T), the right-click menu, chips in the list and the reading pane, the folder pane's Tags section, the Tag filter, Undo, and Settings → Tags with Found In Your Mail and Recently Removed (see [Tags](mail-window.md#tags)) | Available; the desktop app keeps its own tag list on the computer, not copied to or from a WeMailIt server |
| Send Later and Snooze: sent at most once at its time, snoozed mail back unread; the web server acts while you are signed out, the desktop app while it runs (see [Send Later And Snooze](send-later-snooze.md)) | Available; not yet tried against a real Mailcow |
| Drafts saved on the mail server: saved as you write, Changed On Another Device with Compare Copies, Save To Sent (see [Drafts](sending.md#drafts)) | Available |
| Filters: rules kept on the mail server over ManageSieve, in Settings → Filters (see [Filters](filters.md)) | Available when the mail server offers ManageSieve on port 4190; rules made elsewhere are shown read only |
| Vacation replies (out of office), kept on the mail server with the filters, in Settings → Vacation Reply (see [Vacation Reply](vacation-reply.md)) | Available when the mail server offers ManageSieve with Sieve `vacation`; dates need `date` and `relational`; replies made elsewhere are shown read only |
| Contacts (SOGo CardDAV): the Contacts window, suggestions from contacts and Recently Written To, the sender's card, saved names and the look-alike check (see [Contacts](contacts.md)) | Available: synced when you open Contacts or press Sync; adding, editing, deleting (kept 30 days under Recently Deleted), Add To Contacts, Copy To My Contacts and export; lists (making and changing them); Find Duplicates and merging (with Undo for 30 days); the directory planned |
| Calendars (SOGo CalDAV): the Calendar window with Day, Work Week, Week, Month and Agenda, show and hide, event details, Search Events (see [Calendar](calendar.md)) | Available after Find Calendars: new events, editing, moving and deleting (one day, this one and all after it, or the whole series, kept 30 days under Recently Deleted), reminders while WeMailIt is open and Settings → Calendar |
| Meetings and invitations: inviting people, Your Answer (with Answer As… when the meeting does not name your address), invitation cards in mail, Add To My Calendar Only, updating or removing one day of a series from a mail (a removed day kept 30 days under Recently Deleted), putting back a meeting with Put Back And Invite Again (see [Meetings](calendar.md#meetings)) | Available; counter proposals and answering one day of a series planned |
| Scheduling Assistant: busy times of a meeting's people on your mail server (see [Scheduling Assistant](calendar.md#scheduling-assistant)) | Available; optional people and more than one day at a time planned |
| Subscribe To A Calendar by its address, and Import From File (`.ics`) (see [Subscribed Calendars And Calendar Files](calendar.md#subscribed-calendars-and-calendar-files)) | Available, with Export As Calendar File (see [Export A Calendar To A File](calendar.md#export-a-calendar-to-a-file)) |
| Account setup from an email address (Mailcow autoconfig; see [Development](development.md#account-setup-from-an-email-address)) | Available in the desktop app's Detect Settings and the web setup's Look Up (see [First Time Setup](first-time-setup.md#look-up)); not yet tried against a real Mailcow; SRV records not asked |
