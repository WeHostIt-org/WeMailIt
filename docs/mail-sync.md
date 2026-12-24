# Mail Sync

This page describes what WeMailIt's mail engine can do with your mailbox today. The
web server runs the engine: people who sign in to the web client see their own mail,
sync it with the **Sync** button and send from it (see
[The Mail Window](mail-window.md#your-mail-in-the-web-client) and
[Sending Mail](sending.md)), and archive, delete (move to Trash), junk, move, mark read
or unread and flag it (see [Changing Mail](#changing-mail)). The desktop app runs the same engine on your computer: add an account in First Time Setup or Settings → Accounts, then press Sync. On both, accounts also sync by themselves every few minutes (see
[Background Sync](#background-sync)).

## What It Does

- **Connects securely.** WeMailIt connects to your IMAP server with TLS (port 993) or
  STARTTLS (port 143). It checks the server's certificate against your system's trusted
  certificates and refuses unencrypted connections. If a server on port 143 does not
  offer STARTTLS, WeMailIt refuses to connect rather than send your password in clear
  text.
- **Signs in** with your email address (or a separate login name) and password.
- **Finds your folders**, including which one is Sent, Drafts, Trash, Junk and Archive.
  Mailcow tells clients this directly. For other servers WeMailIt guesses from common
  folder names (for example "Sent Items" or "Papierkorb").
- **Keeps a local copy** of each folder's message list: sender, recipients, subject,
  date, flags (read, flagged, answered, draft), size, whether there are attachments,
  and a short preview of the text. Full messages are downloaded only when you open
  them, and are then kept locally, up to 512 MB per account by default (the messages
  opened longest ago are removed from the local copy first and downloaded again when
  needed).
- **Stays up to date efficiently.** Each sync downloads only new messages and the
  changes since the last sync: messages read or flagged elsewhere, and messages deleted
  elsewhere. On Mailcow (Dovecot) this uses the CONDSTORE and QRESYNC extensions, so a
  sync of an unchanged folder costs almost nothing. Servers without them still work;
  WeMailIt then checks the flags of all messages in the folder on each sync.
- **Groups messages into conversations**, also across folders: your reply in *Sent*
  appears in the same conversation as the message in *Inbox*. Conversations are found
  from the reply information mail programs add to messages, and only when the
  subject matches too (ignoring "Re:", "AW:", "Fwd:" and mailing list tags). Replies
  without that information are matched by subject, but only if the sender already
  takes part in the conversation. Two existing conversations are only combined into
  one if the sender of the message linking them takes part in both; otherwise the
  message joins the conversation it replies to, and the others stay as they are.
- **Keeps Junk and Trash separate.** Messages in *Junk* and in *Trash* are grouped
  into their own conversations and never appear inside a conversation of another
  folder, and the other way round. A spam or phishing message that pretends to be a
  reply to one of your real conversations stays in *Junk*. A message you delete
  therefore starts a separate conversation in *Trash*. A folder named like a junk or
  trash folder (for example "Spam") is treated as one even if the server does not
  mark it, as long as no other folder is marked that way.
- **Reads all common message formats**: plain text and HTML, international character
  sets, encoded subjects and file names, and lists attachments.
- **Opening a message does not mark it as read** on the server. The web client marks a
  conversation read when you keep it open for about a second (see
  [Changing Mail](#changing-mail)).
- **Keeps a search index** of the local copy, so you can search your synced mail (see
  [Searching](mail-window.md#searching)). It holds each message's subject, sender and
  recipient names and addresses, its preview, and the text of messages you opened (up
  to 64 KB of text each, while the full message is kept locally). The index is kept
  up to date with every sync, deletion and removal of a full message, and is built for
  existing mail when the server is upgraded. Searching never contacts the mail server:
  IMAP SEARCH is not used yet.

## Background Sync

New mail arrives without pressing **Sync**: each account syncs by itself, the same
way Sync does, and the mail window shows the result the next time it reads the
mail (the sync chip's "last synced" time moves on).

- **How often.** Every 5 minutes per account, give or take 10% so that accounts do not
  all sync at the same moment. On the web server the administrator can change the
  interval or turn it off with `WEMAILIT_BACKGROUND_SYNC_MINUTES` (see
  [Install](install.md#mail-limits)); the first syncs after the server starts are
  spread over the first interval. The desktop app always syncs in the background, the
  first time 10 to 40 seconds after it starts, and 10 to 55 seconds after an account is
  added. A Sync you press that works counts as the account's sync: the next background
  sync comes one interval after it.
- **New mail at once.** When the mail server offers it (IMAP IDLE; Mailcow and most
  servers do), WeMailIt keeps one more connection open per account that syncs in the
  background, and the server says on it when something changes in the **Inbox**: new
  mail, a message removed, or a message marked read or flagged (in another mail
  program, or in WeMailIt itself). The account then syncs a few seconds later, the
  same way the background sync does, instead of waiting for the next interval; the mail
  window shows the new mail the next time it asks (within about 10 seconds, see below).
  Changes close together lead to one sync, and an account syncs this way no sooner than
  10 seconds after its last sync (one in the background or a Sync you press) and after
  the last change WeMailIt itself made to its mail (marking read, moving, deleting):
  the server reports those back too, and they cost at most one sync 10 seconds later.
  A change is never lost: one reported while the account syncs, or while a Sync you
  pressed runs, is followed by one more sync 10 seconds after it. Mail that came while
  the connection was not open (before it opened the first time, or while it was opened
  again) is noticed when it opens: the account then syncs once too. Nothing is changed
  on the mail server through this connection: it only listens (the Inbox is opened
  read-only). It opens only after a sync of the account worked with its current
  password, and it follows background sync exactly: there is none for an account that
  is not synced in the background (**Only When I Press Sync**, the web server's
  background sync turned off, a person who has not used WeMailIt for 30 minutes and has
  no mail window in view, an account waiting after a refused password), and it ends when background sync of the
  account ends, when you sign out, when the account is removed and when its password or
  servers change (it opens again after the next sync with the new ones). Choosing
  **Only When I Press Sync** ends it within a minute on the web server and within 15
  seconds in the desktop app. If the connection drops it is opened again after 30
  seconds, then a minute, two, and so on, at most an hour apart; a connection that went
  silent (a router that forgot it, a computer that slept) is noticed within about 4
  minutes. If the mail server answers the sign-in on it with anything but OK (also
  "try later" answers), or does not answer in time, it is not tried again before the
  account's next sync that works, so it never signs in more often than syncs do; a
  password the server refuses on it is handled like a refused background sync (see
  **When it fails**), never tried again by itself. Folders other than the Inbox still
  sync at the usual interval. A server that does not offer IMAP IDLE syncs every few
  minutes as before. On the web server at most 256 such connections are open in all and
  32 per person, apart from the connections syncs use; the desktop app watches at most
  32 accounts. Accounts beyond that sync at the usual interval.
- **Your choice.** In **Settings → Mail** choose **Every 5 Minutes**, **Every 15
  Minutes**, **Every 30 Minutes** or **Only When I Press Sync**. The choice is saved at
  once ("Saved") and kept: on the web server for you, for all your accounts; in the
  desktop app for all accounts on that computer. It can only make syncing less frequent
  than the server's interval: on a server set to 15 minutes, Every 5 Minutes is not
  offered, and each choice is named by how often it really syncs. The default (when you
  have chosen nothing) is the first choice offered, which follows the administrator's
  interval: it syncs as often as the server does, is named by that interval ("Every 5
  Minutes" on a default server, "Every 15 Minutes" on a server set to 15, "Every Minute"
  on a server set to 1) and is marked **Recommended**. A choice you saved that the
  server no longer allows is shown, and used, as the choice that syncs as often as the
  server. **Only When I Press Sync** takes your accounts out of background sync
  completely, also when WeMailIt opens; Sync still works. A new choice applies from the
  next sync (in the desktop app within about 15 seconds). Choices made quickly one
  after the other (for example with the arrow keys) are saved one at a time, and the
  one chosen last is always the one saved last. When the web server does not sync by
  itself (`WEMAILIT_BACKGROUND_SYNC_MINUTES` is 0), the page says so and keeps your
  choice for when it does. You can read and change only your own choice. A session
  signed in with a Mail Account that opens only some of your accounts (see
  [Whose Mail a Session Opens](sign-in.md#whose-mail-a-session-opens)) can read the
  choice but not change it (`403 partial_mail_access`; the page says to sign in with
  your WeMailIt password to change it), since the choice is for all your accounts. So
  can a Mail Account session that opens none of your accounts (you have none yet, for
  example because the mailbox is not added automatically): it proves nothing about
  your mail. A session signed in with your WeMailIt password can always change it.
- **What you see.** The sync chip's icon turns while a background sync runs; the chip
  keeps its words and its tooltip, stays pressable, and pressing it joins that sync.
  Its tooltip says how often your mail syncs and when next ("Sync Now. Syncs every 5
  minutes; next at 10:40."); a next time that has passed is not shown until the next
  answer. While an account waits for another sync of yours to end, its time has come
  but its sync has not started: the status then names no next time at all (rather than
  "now"), in the web server and the desktop app alike. On wide windows the status bar shows it too ("Last Sync 10:35 · Next 10:40").
- **How the window learns of it.** The mail window asks the status every 10 seconds
  (every 2 seconds while a background sync runs, at once when the tab or window
  becomes visible again, and not while it is hidden). On the web server this ask is
  *passive*: it does not keep the session from idling out, so a window left alone is
  still signed out after 12 hours. It does keep your accounts in background sync while
  the window is in view, so new mail keeps arriving when you only look at it. The
  answer carries a **change marker**
  that moves only when a sync changed your stored mail (new, changed or removed
  messages or folders); a sync that found nothing new moves the last-sync time only.
  The marker starts at a random number each time the server or the app starts, so it
  tells nothing but "changed".
  An answer to an older ask never replaces the answer to a newer one.
- **When the window loads again.** Only when the change marker moved, and once the
  background sync has ended: then the folder counts and the list load again in place.
  Nothing else is replaced: the open conversation stays open, and it loads again only
  when its own row changed (a new reply). A reply that arrived in it is added at the end,
  collapsed and marked **New**, with **1 New Message Below** above the quick reply; a
  reply you are typing keeps its text, the focus and the caret. A conversation that was
  moved or deleted in another mail program while open stays in the reading pane, with
  "This conversation was moved or deleted in another mail program.", until you leave
  it. In the list the rows you are looking at stay where they are (the first row in view
  that is still listed and did not move up holds its place), and a **1 New Message** (or
  **N New Messages**) button above the list takes you to the new rows at the top.
  Another folder, filter, sort or search starts at the top, with nothing counted. If
  such a reload fails, what is shown stays, without an error (the next one tries
  again); only the first load and a Sync you press show "Cannot load mail". Actions you
  take yourself (archive, flag, mark read) do not move the marker; they update the
  window as they always have. On the web server these loads made by the window itself
  are passive too: they carry `X-Passive-Request: 1`, so an open tab that only follows
  mail arriving still lets the session idle out (and your accounts leave background
  sync) as if it only asked the status. Loads after a Sync you press, a click, choosing
  another folder and the first load are ordinary requests.
- **Notices.** When a background sync of an account failed, the chip says **1 Account
  Not Synced** (or **N Accounts Not Synced**) and opens a notice that names the
  account, says when it is tried again, lists the accounts that did sync, and offers
  **Sync Again**; the account's heading in the folder pane gets a warning mark (a key
  mark when its password was refused), with the reason on pointing. The status carries
  only a code for this (`not_synced` or `password_refused`), never the mail server's
  own text. A refused password shows **Sign In Again** on the web (a new sign-in
  stores the new password) and **Password Needed** in the desktop app, also while your
  other accounts sync. A Sync you pressed that failed shows **Sync Failed · 10:20** with
  a notice: the reason, when mail last synced, when it is tried again, and **Sync
  Again**.
- **Offline.** Without a connection (the browser's or system's own signal) the chip
  says **Offline · Synced 10:20**; pressing it still tries once. When the connection is
  back, the window asks the status at once (a passive ask; mail that synced by itself
  meanwhile loads as above). It also syncs at once, unless you chose Only When I Press
  Sync, but only if you used the window (a click or tap, a key, or switching to it) in
  the last 30 minutes: a window left alone sends nothing in your name; its accounts
  sync at the usual interval while you count as active.
- **Whose accounts, on the web server.** Only the accounts of people who have a mail
  window in view (it asked the status in the last 3 minutes) or used WeMailIt in the
  last 30 minutes: a signed-in session (with a WeMailIt password or a Mail Account) that
  did so. Your first sync comes within about 10 seconds after you sign in or open the
  mail window, and the Inbox is watched from then on. A Mail Account session takes part only
  for the mailboxes it can open (see [Whose Mail a Session Opens](sign-in.md#whose-mail-a-session-opens)),
  and only accounts with a stored mailbox password are synced. Signing out stops it, and
  so do 30 minutes without using WeMailIt while its window is hidden or closed; opening
  the window again starts it at once. Signing
  out also ends a background sync of yours that is running at that moment; if your
  sessions end another way (an administrator ends them, or your account is disabled),
  a running background sync notices within 15 seconds and stops.
- **It never gets in your way.** Pressing Sync while a background sync of the same
  account runs joins it: Sync waits for that sync to finish and shows its result, as if
  you had started it. Pressing Sync for another account, or for one folder, makes the
  background sync stop (what it synced is kept) and runs your Sync at once. In the web
  client, whose Sync goes through all your accounts one after the other, no account is
  skipped because of background sync. A background sync also gives way to
  archiving, deleting, moving, marking and to saving a sent message's copy: it stops
  (what it synced is kept) and is tried again a minute later. If a background sync
  that your Sync joined stops that way, your Sync runs by itself instead. Syncs you
  press take turns: one pressed while a Sync of another account (or of a folder) you
  pressed earlier still runs waits for it and then runs, and no background sync starts
  while a Sync of yours waits. At most three Syncs wait at a time, and one gives up
  after waiting 25 minutes; on the web server a Sync that waited is checked again before
  it runs, so after you signed out (or your account was disabled, or the Mail Server is
  no longer trusted) it does not run and asks you to sign in. A press says a sync is
  already running when a Sync of the same account you pressed earlier is still running,
  when three Syncs already wait, or, very unlikely, when a
  background sync did not stop within 10 seconds of being asked or three background
  syncs of the account it joined in a row stopped without a result. On the web server
  each person has one sync at a time, background syncs use at most a quarter of the
  server's mail connections in all, and they do not count against the Sync limit of 20
  in 5 minutes.
- **When it fails.** A failed background sync is tried again after 5 minutes, then 10,
  20, 40, and then once an hour, until one works (or a Sync you press works); the next
  one then comes after the usual interval. When an account that had been failing syncs
  again (for example the connection is back after a long time offline), your other
  accounts that were waiting after failures are tried about a minute later instead of
  waiting out their hour (on the web server: your own accounts; in the desktop app: all
  of them). The desktop app has no "back online" or "woke up" signal yet, so after a
  long time offline the first account to sync again is the one whose wait ends first.
  These waits are measured with the system's monotonic clock: on Linux it does not run
  while the computer sleeps, so a wait that started before the computer went to sleep
  ends that much later. In the desktop app a background sync that
  cannot connect does not change what the account shows: after the computer wakes up
  or while you are offline, accounts keep their last state (for example Connected)
  until a sync works or a Sync you press fails. A refused password in the background
  is never handled unattended: nothing is removed while nobody is there (a mail server
  that refuses every login for a while must not wipe everyone's passwords). On the web
  server the stored password is kept and no session ends, the audit log records
  `mail.background_password_refused` (one entry per account, repeats within a while
  counted in it), and the account is not synced in the background again until a new
  password is stored or a Sync you press works; a Sync you press then handles the
  refusal as always (see [Your Password](#your-password)). A Sync you pressed that
  joined the background sync handles its refusal too, for the password that
  background sync used: if you signed in with a new password meanwhile, the new one is
  kept (and your Sync runs by itself with it), and the audit entry
  (`mail.password_rejected`) notes that a background sync met the refusal. Whenever a
  refusal turns out to be about a password older than the one stored by then (a Sync
  you pressed, or joined, still used the old one), nothing is removed and no session
  ends: the Sync says to try again, and the audit log records
  `mail.password_refusal_stale`. Signing in
  with your Mail Account and a new password ends a background sync of yours that is
  still running with the old one. In the desktop app the account shows Password Needed
  and keeps its saved password; it is not synced in the background again until a new
  password is entered or a Sync you press works, and a Sync you press (or one that
  joined the background sync) handles the refusal as always (the password removed only
  for a clear "wrong password" answer). Either way the mailbox is not locked by
  repeated wrong passwords.
- **What is remembered.** The waits, failures and parked accounts are kept in memory
  only. They start afresh after a restart of the web server or the desktop app, and on
  the web server for a person whose accounts have been out of background sync for an
  hour (they leave it 30 minutes after their last request, once no mail window of theirs
  is in view). An account parked after a
  refused password is then tried once more by itself (on the web server while its
  password is still stored; in the desktop app unless it shows Password Needed), and
  parked again if it is refused.
- **When it stops.** It stops with the web server, and when the desktop app exits (a
  running background sync is ended; what it synced is kept).

## Changing Mail

The engine can change mail on the mail server: mark messages read or unread, flag and
unflag them, move them to another folder of the same account, archive them, move them
to Trash ("Delete"), and mark them as junk or not junk. The mail window offers all of them
(**Archive**, **Delete**, **Junk** / **Not Junk**, **Move To**, **Mark Read** / **Mark
Unread** and **Flag**, for one conversation or several at once), and a conversation you
keep open for about a second is marked read (see
[The Mail Window](mail-window.md#changing-mail)).

- **The mail server first, then the local copy.** A change is made on the mail server,
  and the local copy is changed only for the messages the server confirmed. If the
  server refuses or cannot be reached, nothing changes locally. A message that was
  moved or deleted elsewhere in the meantime is reported as gone, not as an error, and
  is removed from the local copy.
- **Nothing is deleted permanently.** Delete moves messages to the account's Trash
  folder; deleting from Trash is refused, and there is no "empty Trash". When moving,
  WeMailIt removes from the old folder exactly the messages it moved, never other
  messages that happen to be marked for deletion.
- **How messages are moved.** WeMailIt uses the server's MOVE command when the server
  has it (Mailcow/Dovecot does). Otherwise it copies the messages, marks exactly those
  copies' originals deleted and removes only them (this needs the server's UIDPLUS
  extension). If the copy worked but the originals could not be removed, they are
  unmarked again and reported as "copied, not removed": the message is then in both
  folders, never in none. A server with neither MOVE nor UIDPLUS is refused before
  anything changes. Large selections are sent in several commands, each naming at most
  1 000 bytes of message numbers.
- **A move that is cut off.** Once a move has started on the server it runs to its end
  even if you close the browser tab, and the local copy is updated with it. If the
  connection is lost or the time limit is reached half-way, WeMailIt connects once more
  to unmark the originals it had marked deleted, so that no other mail program removes
  them; each message is then reported as moved, "copied, not removed", "copied, still
  marked deleted" (unmarking failed: the message is in both folders, and another mail
  program that removes deleted messages would remove the original) or "not known"
  (with MOVE, or if the server refused part-way). Both folders are then checked in full
  at their next sync, which shows where the messages are.
- **The server's word on copies is checked.** After a move WeMailIt stores the copies
  under the numbers the server reports. It ignores a report that names one number
  twice, does not reuse a stored message unless it has the same Message-ID, size and
  date, and at the next sync it checks such copies against the server again, replacing
  any that turn out to be another message and removing any that are not there.
- **A conversation means its messages in one folder.** Archiving or deleting a
  conversation moves only its messages in the folder you are looking at; your reply in
  *Sent* stays in *Sent*. Marking a conversation read works the same way.
- **Archive needs an Archive folder.** WeMailIt uses the folder the server marks as the
  archive. If an account has none, Archive says so and changes nothing.
- **Junk.** Marking as junk moves messages to the Junk folder; "Not Junk" moves them from
  Junk back to the Inbox. Where the server allows it, WeMailIt also sets the `$Junk` or
  `$NotJunk` keyword on the moved messages after the move, so the server's spam filter
  can learn from it (a move that fails leaves no keyword behind).
- **Changes made at the same time elsewhere.** Only the flag you change is touched: if
  another mail program flags a message while WeMailIt marks it read, both changes stay.
  If both change the same flag, the later change wins. The next sync picks up whatever
  the server ends up with.
- **Undo** (see [The Mail Window](mail-window.md#undo)) is an ordinary change back. For a
  move, the server reports each moved message's id in the folder it went to
  (`movedToMessageId`, from the server's MOVE/COPYUID answer), and Undo moves those ids
  back to the folder they came from through the same move route; a message without an
  id cannot be undone that way. For a read or flag change, the server reports what each
  message was just before it (`wasSeen`, `wasFlagged`), and Undo sets each one back. That
  earlier state is what the mail server itself had: WeMailIt asks for the messages' flags
  (`UID FETCH … (FLAGS)`) in the same session, right before it changes them, rather than
  trusting its own copy, which may not have seen a change made in another mail program
  yet. A message the server sent no flags for has no earlier state; Undo leaves it alone,
  so it never takes away a read state or flag it did not set. Undo of Junk is a move out
  of Junk, so the engine sets `$NotJunk` on the way, the same as Not Junk.
- **Read-only folders and missing permissions** are reported as refused ("The mail
  server does not allow changes in this folder"), and nothing changes.
- **Limits.** One change covers at most 1 000 messages (counting a conversation as its
  messages in the folder). A change waits up to 10 seconds for a running sync of the
  account, then reports that it is busy; marking read or flagging is cut off after 20
  seconds, a move after 2 minutes (then up to 30 seconds more to undo what it can). On a
  shared server each person can run 2 changes at once and 120 a minute (every request
  counts, also one that is refused), and the whole server 24 at once.

## Protection Against Broken or Hostile Servers

WeMailIt treats what a mail server sends as untrusted, so a broken or malicious
server cannot crash it, fill its memory or make it lose mail:

- **Very large or malformed responses are rejected.** A single opened message may be
  up to 64 MB by default (the limit can be set up to 256 MB); larger messages are not
  downloaded. Everything else the server sends is limited much more tightly. When
  the server sends something WeMailIt cannot read, the sync of that folder fails with
  an error and is retried on the next sync. Nothing is skipped and nothing is deleted
  locally because of it.
- **Deeply nested messages are still synced.** If the structure of a message is
  nested too deeply to read safely (some spam is built that way), WeMailIt stores the
  message without its attachment information instead of failing.
- **A server that stops answering is cut off.** Each request to the server has a
  time limit, so a stalled or extremely slow server cannot block your account.
  Downloads of large messages are allowed as long as data keeps arriving at a
  reasonable speed (about 32 KB per second or more). A whole sync stops taking on
  new work after 10 minutes and is cut off after 20: what was synced is kept, the
  folders it did not reach are reported as postponed, and the next sync continues
  where it stopped.
- **A folder is never emptied by mistake.** If the server claims a folder has
  messages but cannot list any of them, WeMailIt keeps its local copy and reports
  an error instead. A folder list without *Inbox* (for example an empty one) or with
  more than 10 000 folders is refused, and the local folders are kept.
- **Floods are bounded.** A server that sends huge amounts of flag data, or answers
  requests for new messages with nothing, cannot keep a sync busy: the excess is
  dropped and the flags are fully checked again on the next sync.
- **Removing an account is final.** Syncs of the account that are still running are
  stopped, its passwords are deleted first, and an account added later never takes
  over anything of the removed one.
- **Very long reply chains are shortened.** For threading, WeMailIt remembers the
  first message and the latest 50 messages a message refers to.

## On a Shared WeMailIt Server

When several people use one WeMailIt server:

- **Your mail stays yours.** Every account belongs to the person who added it. Nobody
  else can see, sync, open, reply to or remove it, and asking for someone else's
  folder or message looks exactly like asking for one that does not exist.
- **A Mail Account session sees only mail from the server that checked it.** If you
  signed in with your Mail Account, you see only your accounts on the IMAP server that
  checked your password. When the administrator changes that server, Mail Account
  sessions end and stored mailbox passwords are deleted, so nobody who controls a new
  server can open mail synced from the old one. See
  [Whose Mail a Session Opens](sign-in.md#whose-mail-a-session-opens).
- **Only the configured mail servers.** The WeMailIt web server connects only to the
  mail servers the administrator configured (the Mail Server, and Mailbox Login's
  custom IMAP server), each only on its own configured port. It refuses addresses
  inside its own network and cloud metadata services, unless the administrator named
  the mail server by such an address, or stated that the named mail server is on a
  private network (for example a Mailcow next to WeMailIt). See
  [Sign-In](sign-in.md#mail-servers-and-the-connection-policy).
- **Mailboxes come from Mailbox Login or Link Mailbox.** In the web client a mailbox is
  added when its owner signs in with their Mail Account (if the administrator allows
  it), or when they link it in **Settings → Mail Accounts**, where they can also replace
  its saved password or unlink it (see
  [Linking Your Own Mailbox](sign-in.md#linking-your-own-mailbox)). Only one mailbox at
  the administrator's Mail Server can be linked per person for now.
- **Fair use.** By default each person can have up to 20 accounts. Sync is one at a
  time per person (a Sync of another account or folder pressed while another Sync of
  yours runs waits its turn; pressing Sync again for an account whose Sync you pressed
  is still running says it is busy; a background sync never does: Sync joins it or it
  gives way) and at most 20 times in 5 minutes. Each person has up to 4 connections to mail servers at once, and the
  whole server up to 64. Mailbox Login password checks have their own 8 connections,
  so sign-in keeps working while syncs are busy. The administrator can change these
  limits (see [Install](install.md#mail-limits)).
- **Error messages are short.** They say what kind of problem happened (for example
  "Could not connect to the mail server.") but not technical details; the
  administrator finds those in the server log.

## Your Password

Passwords are never written to the mail store (`mail.db` in the desktop app, the
schema `mail` on the web server), to logs or to error
messages. On the web server the mailbox password from your Mail Account sign-in is
stored encrypted with the server's master key, bound to you and that mailbox (see
[Stored Mailbox Passwords](sign-in.md#stored-mailbox-passwords)). If the mail server
refuses it on something you do (a Sync, opening a message, a download, a change to your
mail; any refused sign-in counts, a temporary failure such as "try later" does not), it
is deleted and you are asked to sign in again. A refusal met by background sync deletes
nothing unless a Sync you pressed joined it (see [Background Sync](#background-sync)). The desktop app saves
each account's password in Windows Credential Manager. If the mail server refuses it
on a sync, the account shows **Password Needed**, in Settings → Accounts and on the
sync chip in the mail window, also after a restart. The saved password is removed only
by a Sync you press (never by a background sync alone), and only
when the server answers with the standard "wrong user name or password" code (IMAP
`NO [AUTHENTICATIONFAILED]`); sync then skips the account, so the mailbox is not locked
by repeated wrong passwords. A plain `NO`, a notice such as `NO [ALERT]`, no saved
password, a timeout, a network error or a "try later" answer never removes it. The
other accounts keep syncing. Enter the new one with **Change Password**. An account
showing Password Needed is not synced in the background, even when its password was
kept, until a new password is entered or a Sync you press works.

## Not Supported Yet

- Sending mail: see [Sending mail](sending.md) (engine only, too).
- Notifications for new mail on your phone, in the browser or on the desktop. New mail
  in the Inbox is synced within seconds when the mail server offers IMAP IDLE (see
  **New mail at once** in [Background Sync](#background-sync)), but WeMailIt shows it
  only in an open mail window, which learns of it within about 10 seconds. Other folders
  are not watched: they sync at the usual interval.
- A choice per account: the choice in Settings → Mail is for all accounts.
- Searching on the mail server (IMAP SEARCH), for mail that is not synced yet. Only the
  local copy is searched.
- Deleting mail permanently, or emptying Trash: WeMailIt never does either (see
  [Changing Mail](#changing-mail)).
- Sign-in with OAuth (for example Google or Microsoft 365 accounts that require it).
- Very large mailboxes are synced from the oldest message on, with no way yet to start
  from recent mail only. This works but can take a while for tens of thousands of
  messages. WeMailIt keeps at most 250 000 messages per account by default (the
  oldest first); beyond that, new messages are not downloaded until messages are
  deleted on the server, and the sync report says the limit was reached.
- Conversations are not split again if messages are deleted.
- A conversation whose subject changes part-way (someone edits the subject of a
  reply) continues as a new conversation.
