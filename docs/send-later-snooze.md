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
- On a phone, **Send Later** is the first item of the composer's **More**. It opens the
  quick choices and the phone's own date and time pickers, with the chosen time said in
  words under them.
- The message is saved in Drafts on your mail server, as usual, and waits in
  **Scheduled** (in the folder pane, under Flagged, with how many wait; it says **Not
  Sent** in red when one needs you). A note says when it goes, with **Undo** (it stays a
  draft and opens again).
- **Scheduled** is a view: the list (soonest first, across all accounts) in the list
  pane; the chosen message, with **Send Now**, **Edit**, **Change Time**, **Pause** and
  **Keep As Draft**, in the reading pane. A message that could not be sent says why (for example
  the mail server could not be reached, or the draft was changed in another mail
  program) and stays on the list. Change Time pauses it first, so it is never sent while
  its time is being changed.
- **Edit** opens the message in the composer. While it is open there it is **paused**, so
  it never goes out half-edited (also when the draft is opened from Drafts). The composer
  says so, with **Keep Schedule**: it saves your changes and puts the message back on its
  time. **Send** sends it at once through its schedule. If its time passed while you were
  editing, nothing was sent, and Keep Schedule asks: **Send Now**, **Choose A New Time**
  or **Keep As Draft**. Closing the composer while it is paused asks **Keep It
  Scheduled?** (**Keep Schedule** or **Leave It Paused**), so it never stays paused
  without you knowing. When Edit cannot open the composer (another message is open), the
  pause is undone and the message is back on its time. If it could not be paused at all
  (it was going out right then), the composer says it is not paused.
- **Send while editing** saves your changes with a time 10 minutes ahead, then sends at
  once. If that send fails, the message is **paused again** and the composer says it was
  not sent, so it never goes out 10 minutes later without you knowing; if even the pause
  fails, it says when it would go and how to stop it. Recipients typed but not yet turned
  into chips are part of what Keep Schedule and Send save.
- **While a message is being sent from Scheduled** (a few seconds), an ordinary Send,
  save or Discard of its draft is refused (`409 conflict`), so it is never sent a second
  time by hand.
- **Your sending limits** count every recipient (To, Cc and Bcc) of the scheduled copy,
  checked right before it goes, also for Send Now. Over them, it is tried again later.
- **The sender** is always the account's own address.
- **Sent at most once.** Before sending, the server claims the message in its database
  with a one-time token; a second worker, a restart or a second press of Send Now finds
  it already claimed and leaves it. The copy in Drafts is removed only after the copy in
  Sent is saved. A send is ended after 10 minutes; a claim left by a stopped server is
  given back only when the message was never handed to the mail server, otherwise it is
  **May Have Been Sent**.
- **May Have Been Sent** is never sent again by itself. As the approved mockup shows, the
  view offers only **Open Sent Folder** and **Keep As Draft** (no resend button); the
  routes send it again or give it a new time only with `maySendTwice` (the person
  confirmed it may go out twice).
- **Held For Your Check.** When your WeMailIt password is changed or reset, you sign in
  with a recovery code, an administrator makes a password link or resets two-step
  verification for you, you use Sign Out Everywhere, or your saved mailbox password is
  replaced, every message waiting to be sent is held. It is never sent by itself; signed
  in, you choose **Send Now**, **Change Time** (it goes on at the new time) or **Keep As
  Draft** for each, or **Resume All**. Each message keeps a mark of your sign-in
  details (times and version numbers only, never a password or code) and the server
  compares it twice: when the message is due, and once more right before it is handed
  to the mail server, so a change it was not told about, or one in between, still
  holds it. Sign Out Everywhere is in the mark too (the time of the last one, from the
  audit log). Saving the same mailbox password again changes nothing. A recovery sign-in
  cannot open mail at all, so it can neither resume, send nor change the time of a held
  message.
- **Not held:** turning on two-step verification, removing a passkey, or an
  administrator switching off a sign-in method. These end sessions but hold nothing
  (a decision of the security re-review).
- **False holds:** the mark holds every account's mailbox password version and the
  newest password link of the person, so linking or unlinking any mailbox, an old link
  removed when links are tidied, or the audit log no longer keeping your last Sign Out
  Everywhere also holds your messages. That is safe (nothing goes out unchecked), only
  a little surprising: press **Resume All**.
- **The desktop app** never holds a message For Your Check (it sends only while you use
  it), so it has no Resume All.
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
people (each person's oldest first), and starts **one per person per round**: a person's
next ones wait for the next round. A person whose message is still being worked on is
skipped, so one person's slow send never holds up anyone else's: the rounds go on every
30 seconds while it runs. At most 4 people are worked on at once, never two messages of
one person, each within 12 minutes (the send itself ends after 10). A person waiting for
one of the 4 places keeps their turn in the line (first come, first served) until one is
free; every place is given back within 12 minutes, so the wait ends. An item that panics
is logged (ids only) and its person's place given back; a claim it left is settled by the
stale-claim rule. The last check before the hand-off always runs: the person is the one
the first checks read, so a failed second lookup can no longer skip it. Before sending, it reads the
Drafts folder again; if a sync of that account is already running (for example the one
that saves the Sent copy of the message before), it waits up to 5 seconds for it rather
than failing the send. The new-reply check pages
through every person with snoozed mail in turn. Reading the Snoozed list counts as a mail
action against your limits.

## Storage

The tables `scheduled_sends` and `snoozes` come with SQLite migration 36 and PostgreSQL
migration 15 (after mail search's 34/35 and 13/14).

Nothing is ever deleted from them yet, so they grow: a row of `scheduled_sends` per
message scheduled (sent, kept as a draft and May Have Been Sent ones stay), and a row of
`snoozes` (with its `snoozed_messages`, one per Message-ID) per snooze, woken ones
included. Proposed bound, waiting for approval because it deletes: remove finished rows
(`sent`, `kept`, a `snoozes` row `ended` or woken) 30 days after they finished, never a
waiting, paused, held, Not Sent or May Have Been Sent one, nor an open snooze.

The desktop app wakes each snooze within 12 minutes, below the 15-minute rule after which
an unfinished wake is tried again.

## Not Supported Yet

- Recurring sends, and Snooze in the desktop app's right-click menu of the reading pane.
- Nothing has been tried against a real Mailcow server yet.
