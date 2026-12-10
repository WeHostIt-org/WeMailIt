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

- In the composer, **Send Later** (next to Send) opens **Send Later**: Later Today,
  Tomorrow Morning, Tomorrow Afternoon, Monday Morning, or **Choose Date And Time**. The
  time is at least 2 minutes and at most a year ahead, in your browser's time zone
  (shown under the choices).
- The message is saved in Drafts on your mail server, as usual, and waits in
  **Scheduled And Snoozed** (in the folder pane, under Flagged). A note says when it goes,
  with **Undo** (it stays a draft and opens again).
- In the list: **Pause**, **Change Time**, **Send Now** and **Keep As Draft**. A message
  that could not be sent says why (for example the mail server could not be reached, or
  the draft was changed in another mail program) and stays on the list.
- **Sent at most once.** Before sending, the server claims the message in its database
  with a one-time token; a second worker, a restart or a second press of Send Now finds
  it already claimed and leaves it. The copy in Drafts is removed only after the copy in
  Sent is saved.
- Only you can see, change or send your scheduled messages; anyone else's id is answered
  as if it did not exist. A blocked person's messages are not sent: they are held, and
  sent only if they are unblocked and press Send Now or Change Time.

## Snooze

- Right-click a conversation and choose **Snooze…**. The first time, WeMailIt asks
  **Make A Snoozed Folder?**: snoozed mail waits in a folder called Snoozed on your mail
  server (a folder of that name already there is used), so other mail programs see it
  there too.
- At its time, or with **Wake Now** in Scheduled And Snoozed, the mail goes back to the
  folder it came from (to the Inbox if that folder is gone), unread. A new reply in the
  conversation brings it back early.
- Mail in Drafts, Sent, Trash and Junk cannot be snoozed. Mail that came back is listed
  for a week under **Came Back This Week**.

## The Administrator's Switch

Administration → General → **Send And Wake Mail While People Are Signed Out** (on by
default). Off: the web client does not offer Send Later or Snooze; what waits stays where
it is, marked **Paused By Your Administrator**, and nothing is lost. Back on, it goes on
by itself.

## Not Supported Yet

- Recurring sends and Snooze in the desktop app's right-click menu of the reading pane.
- Nothing has been tried against a real Mailcow server yet.
