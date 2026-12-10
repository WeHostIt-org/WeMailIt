# Send Later And Snooze

**Send Later** keeps a message you wrote and sends it at the time you choose. **Snooze**
moves mail out of the way until a time you choose, then brings it back, unread. Nothing
is ever deleted by either.

## Who Sends And Wakes

| Where you use WeMailIt | Who acts | When you are signed out or the computer is off |
|---|---|---|
| Web client | The WeMailIt server, every 30 seconds | Still sent and woken, with your saved mailbox password, unless your administrator switched it off |
| Desktop app | The desktop app itself, while it runs | Waits until the app runs again; a message more than an hour late is held for you to decide |

## Send Later

- In the composer, **Send** is a split button: the main part sends now, the arrow beside
  it (or **Ctrl+Shift+Enter**) opens **Send Later**: Later Today, Tomorrow Morning,
  Tomorrow Afternoon, Monday Morning, or **Choose Date And Time…**. Up and Down move, 1 to
  4 take a quick choice, Escape closes. The time is at least 2 minutes and at most a year
  ahead, in your browser's time zone (shown under the choices). In the desktop app the
  menu says that the computer has to be on, with WeMailIt running, at that time.
- The message is saved in Drafts on your mail server, as usual, and waits in
  **Scheduled** (in the folder pane, under Flagged, with how many wait; it says **Not
  Sent** in red when one needs you). A note says when it goes, with **Undo** (it stays a
  draft and opens again).
- **Scheduled** is a view: the list (soonest first, across all accounts) in the list
  pane; the chosen message, with **Send Now**, **Change Time**, **Pause** and **Keep As
  Draft**, in the reading pane. A message that could not be sent says why (for example
  the mail server could not be reached, or the draft was changed in another mail
  program) and stays on the list. Change Time pauses it first, so it is never sent while
  its time is being changed.
- **Your sending limits** count every recipient (To, Cc and Bcc) of the scheduled copy,
  checked right before it goes, also for Send Now. Over them, it is tried again later.
- **The sender** is always the account's own address.
- **Sent at most once.** Before sending, the server claims the message in its database
  with a one-time token; a second worker, a restart or a second press of Send Now finds
  it already claimed and leaves it. The copy in Drafts is removed only after the copy in
  Sent is saved. A send is ended after 10 minutes; a claim left by a stopped server is
  given back only when the message was never handed to the mail server, otherwise it is
  **May Have Been Sent**.
- **May Have Been Sent** is never sent again by itself. The view offers **Open Sent
  Folder** and **Keep As Draft**; the routes send it again or give it a new time only
  with `maySendTwice` (the person confirmed it may go out twice).
- **Held For Your Check.** When your WeMailIt password is changed or reset, you sign in
  with a recovery code, an administrator makes a password link or resets two-step
  verification for you, you use Sign Out Everywhere, or your saved mailbox password is
  replaced, every message waiting to be sent is held. It is never sent by itself; signed
  in, you choose **Send Now**, **Change Time** (it goes on at the new time) or **Keep As
  Draft** for each, or **Resume All**. Each message keeps a mark of your sign-in
  details (times and version numbers only, never a password or code) and the server
  compares it right before sending, so a change it was not told about still holds it.
  Saving the same mailbox password again changes nothing.
- Only you can see, change or send your scheduled messages; anyone else's id is answered
  as if it did not exist. A blocked person's messages are not sent: they are held, and
  sent only if they are unblocked and press Send Now or Change Time. Messages of a
  single sign-on session are held when you no longer have a linked single sign-on
  identity.

## Snooze

- Right-click a conversation and choose **Snooze…**. The first time, WeMailIt asks
  **Make A Snoozed Folder?**: snoozed mail waits in a folder called Snoozed on your mail
  server (a folder of that name already there is used), so other mail programs see it
  there too.
- **Snoozed** is a view under Scheduled: when each comes back, soonest first, with **Wake
  Now** and **Change Time** for the chosen one. Mail that came back is listed for a week
  under **Came Back This Week**.
- At its time, or with Wake Now, the mail goes back to the folder it came from (to the
  Inbox if that folder is gone), unread. A new reply in the conversation brings it back
  early.
- WeMailIt writes down what it snoozes **before** moving it, and keeps the snooze open
  while any of its mail is still in the Snoozed folder, so nothing is ever left there
  without a time. At most 1,000 conversations wait at once; over that, nothing is moved.
- Each snooze remembers the Snoozed folder it went to. Choosing another Snoozed folder
  later does not strand it. If that folder is renamed or removed on the mail server, the
  snooze stays open and says **Folder Missing**; it comes back once the folder is there
  again (or move its mail by hand). Nothing is deleted.
- Mail in Drafts, Sent, Trash and Junk cannot be snoozed.

## The Administrator's Switch

Administration → General → **Send And Wake Mail While People Are Signed Out** (on by
default). Off: the web client does not offer Send Later or Snooze; what waits stays where
it is, marked **Paused By Your Administrator**, and nothing is claimed, held or lost. Back
on, it goes on by itself. Saving the General settings without this field keeps its
value.

## How The Server Works Through Them

Every 30 seconds the server takes the messages and snoozes that are due, fairly across
people (each person's oldest first), works on at most 4 people at once and on one message
of a person at a time, and gives each at most 12 minutes. Before sending, it reads the
Drafts folder again; if a sync of that account is already running (for example the one
that saves the Sent copy of the message before), it waits up to 5 seconds for it rather
than failing the send. The new-reply check pages
through every person with snoozed mail in turn. Reading the Snoozed list counts as a mail
action against your limits.

## Storage

The tables `scheduled_sends` and `snoozes` come with SQLite migration 36 and PostgreSQL
migration 15 (after mail search's 34/35 and 13/14).

## Not Supported Yet

- Editing a scheduled message from the Scheduled view (open it from Drafts instead),
  recurring sends, Send Later on a phone, and Snooze in the desktop app's right-click
  menu of the reading pane.
- Nothing has been tried against a real Mailcow server yet.
