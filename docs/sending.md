# Sending Mail

This page describes what happens when WeMailIt sends mail. In the web client you write
messages in the composer (see [The Mail Window](mail-window.md#writing-and-sending));
the WeMailIt server sends them with the mail engine described here. The desktop app
sends with the same engine on your computer.

## What It Does

- **Sends through your mail server.** WeMailIt hands messages to your server's
  submission service, the same way other mail programs do. For Mailcow that is port
  587 with STARTTLS (the default) or port 465 with TLS.
- **Connects securely.** It checks the server's certificate against your system's
  trusted certificates and never sends your password over an unencrypted connection.
  If the server on port 587 does not offer STARTTLS, or refuses it, WeMailIt stops
  before signing in instead of falling back to an unencrypted connection.
- **Signs in** with the same login name and password as for reading mail (Mailcow uses
  one password for both). A separate sending password can be set if your server needs
  one. In the desktop app, adding an account, changing its password and Server Settings
  sign in to the sending server to check the password, without sending anything; only a
  clear "wrong password" answer (SMTP 535) asks for a separate sending password.
- **Writes standard messages**: plain text, optionally with an HTML version, and any
  number of attachments. Subjects, names and file names in any language work, and
  messages display correctly in other mail programs.
- **Sends pictures in the text inside the message.** The HTML version and its pictures
  travel together as `multipart/related`; each picture has a random Content-ID
  (`<32 hex digits>@wemailit`) that the HTML names with `cid:`, so nothing is loaded
  from the internet when the message is read. Before a picture is saved or sent, the
  engine removes its location and camera details without changing the picture: in JPEG
  the Exif (keeping only the orientation), XMP, IPTC, MPF, comments and anything after
  the end of the image, and the small preview picture inside a JFIF header; in PNG every
  text, `eXIf` and time chunk (only the chunks that draw the picture, and its colour and
  size information, are kept); in WebP the `EXIF` and `XMP` chunks; in GIF comments,
  plain-text blocks and application data except the animation's repeat count and its
  colour profile. A picture whose details you chose to keep is still read to its end,
  and nothing after the end of the image goes out. A picture the engine cannot read
  safely is refused rather than sent with its details, and so is a moving (animated)
  WebP picture, whose size cannot be read without decoding it: attach it as a file
  instead. If the text shows a picture of WeMailIt's own that the request does not
  carry, nothing is saved or sent (the picture would be lost); the refusal names
  `pictures` with the code `not_found`. Only pictures in the text are changed:
  attachments are sent as they are, details included, and the composer says so before
  a picture becomes an attachment. See
  [Pictures In The Text](mail-window.md#pictures-in-the-text).
- **Keeps Bcc private.** Blind-copy recipients get the message but do not appear in
  it. Your own copy in _Sent_ lists them, so you can see who you sent it to.
- **Threads replies.** A reply carries the information that lets your and your
  recipients' mail programs show it in the same conversation as the original. Forwards
  are linked to the original too.
- **Never drops the quote silently.** A reply or forward quotes the original's text
  below yours. The composer keeps **Send** unavailable until the original has loaded;
  if it cannot be loaded, the composer says that the original is not included and why,
  and you can then send the message knowingly without it.
- **Forwards the original's attachments.** When you forward a message, its attached
  files are listed in the composer under **Include Attachments From The Original**,
  all ticked. Untick any you do not want to send. The server takes the ticked files
  from its stored copy of the original (or from your mail server), so they are never
  downloaded to your browser and uploaded again. The pictures the original's text shows
  (inline parts with a Content-ID) are listed after its files and sent as files too;
  those under 50 KB (logos, signatures) start unticked. A file sent inline without a
  Content-ID (some phones and Apple Mail send photos and PDFs that way) is listed and
  sent like any other attached file. Each forwarded file keeps its name, cleaned the same way
  as a name offered for saving (see **Attachment names** in
  [Your Mail in the Web Client](mail-window.md#your-mail-in-the-web-client)):
  control characters, direction-changing and other invisible characters, and path
  separators are replaced, so a name cannot disguise its type. A message attached to
  the original (`message/…`) arrives as a plain file (`application/octet-stream`)
  whose name ends in `.eml`: recipients can still open it as a message, but mail
  filters do not read it as part of yours. The
  forwarded files count towards the attachment limits below like files you attach
  yourself; a file over the limit is marked **Too Large** and must be unticked before
  you can send. Only files of the message you are forwarding can be sent this way, and
  only from your own account: anything else is refused, and nothing is sent. If the
  original changed in the meantime and one of its files is gone, nothing is sent and
  the composer names the file and asks you to untick it.
- **Marks the original as replied to or forwarded.** After a reply has been sent,
  WeMailIt marks the original as answered on your mail server; after a forward, as
  forwarded. The message list and the reading pane show a reply or forward symbol on
  it, and other mail programs see the same marks. Marks set by other mail programs are
  shown too, after the next sync. A folder that does not allow the forwarded mark (some
  servers allow only standard flags) is left as it is, without a message. If the mark
  cannot be set (for example the folder is read-only or the connection drops), the
  message is still sent; only the mark is missing.
- **Saves a copy in your Sent folder.** Mailcow does not do this by itself, so
  WeMailIt stores the message in _Sent_, marked as read, and it appears in the
  conversation. WeMailIt reports that the message was sent as soon as the server
  accepted it; the copy in _Sent_ is saved right after, in the background (if a sync
  of the account is running, after it), and its result is reported separately.
- **Checks limits before sending.** By default a message may have at most 100
  recipients and 50 attachments of up to 20 MB each, and be at most 25 MB in total
  (the text counts towards the 25 MB too). A message over these limits is refused
  before anything is sent. The composer gets these limits from the server, so it shows
  the same numbers the server checks, and warns before you press Send.
- **Always sends from your own address.** The From address is the address of the
  mailbox you choose in the composer; the server refuses any other, and it only ever
  uses the mail server settings stored for that mailbox.
- **Tells you exactly what happened:**
  - which recipients the server accepted and which it refused, with the server's
    reason, shortened to 100 characters (for example an address that does not
    exist). If some recipients are
    refused, the message still goes to the others;
  - if _every_ recipient is refused, nothing is sent;
  - if the message was sent but the copy in _Sent_ could not be saved, WeMailIt says
    so separately. The message is not sent again;
  - if the connection breaks right after the message was handed over, WeMailIt cannot
    know whether the server got it, and says so instead of guessing, so you can check
    before sending it again;
  - if the message is larger than the server allows, it is not sent.
- **Addresses with non-Latin characters** (for example `jürgen@bücher.example`) work
  when the server supports them (Mailcow does).
- **Pressing Send twice sends once.** The web client gives each press of Send a key.
  If the answer is lost on the way back (for example a dropped connection to the
  WeMailIt server), it asks again with the same key, up to three more times; the
  server then reports the first result instead of sending the message again. This
  holds for a reply or forward too: a retry answers what happened the first time, even
  if the original, its files or the limits changed in the meantime. When it
  still cannot tell, the composer says **May Have Been Sent** and offers no way to send
  the message again: look in _Sent_ first.
- **A refused sign-in for sending is not treated as a wrong password.** If the
  outgoing server rejects the sign-in (SMTP code 535), the message is not sent and the
  composer says so, but your saved password is kept and you stay signed in: some mail
  servers need a separate permission or password for sending, so the refusal does not
  prove that your mailbox password is wrong. If the outgoing server only cannot check
  the password right now (a temporary failure such as code 454), WeMailIt reports that
  the mail server is unavailable; nothing is sent and you can try again.
- **Limits per person** on a shared WeMailIt server: at most 20 messages in 10 minutes
  and 200 recipients in an hour, one message at a time. Repeats of a send (same key) do
  not count.
- **Closing the window does not cut off a send.** Once WeMailIt has started handing
  the message to your server, it finishes and remembers the result, even if the app
  or browser tab that asked for it goes away.
- **On a shared WeMailIt server** the same protections as for
  [mail sync](mail-sync.md#on-a-shared-wemailit-server) apply: only your own accounts
  can send, a reply can only refer to your own messages, and the sending server must
  be a public mail server unless the administrator stated that the mail servers are on
  a private network. Who can send from which account follows who can read it (see
  [Whose Mail a Session Opens](sign-in.md#whose-mail-a-session-opens)):
  - signed in with your **WeMailIt password**: from all of your accounts;
  - signed in with your **mailbox password** (Mailbox Login): only from accounts at
    the mail server that checked that password. Your other accounts, their sends and
    their messages behave as if they did not exist, so a reply can only refer to mail
    in an account you can see;
  - a **recovery** or **single sign-on** session cannot send (or read) mail at all.
- **When the administrator changes the mail server**, the mailbox passwords checked
  by the old server are deleted and Mailbox Login sessions end. Your accounts at the
  old server can no longer send: WeMailIt says that no mailbox password is stored for
  the account and contacts no server. Sign in with your mailbox password to get an
  account at the new server.

## Drafts

A message you start and do not send is saved in the **Drafts folder of the account in
From**, on your mail server, so you can finish it on another device or in another mail
program.

- **Which folder is Drafts:** the folder the server marks as Drafts (the `\Drafts`
  special-use mark; Mailcow marks its Drafts folder this way). Without a mark, a folder
  named exactly "Drafts" is used. If the account has neither, WeMailIt asks once:
  **Create Drafts Folder** makes one (marked as Drafts when the server allows it), and
  **Choose A Folder** uses a folder you pick, remembered for the account. WeMailIt never
  makes a folder without asking. Any folder you can open can be chosen except one with a
  special use WeMailIt knows: Inbox, Sent, Trash, Junk and Archive (their mail would be
  treated as drafts) and the server's All and Flagged views. A folder with a mark
  WeMailIt does not know (for example `\Important`) counts as a plain folder and can be
  chosen. Create Drafts Folder does not take an existing folder named "Drafts" that has
  another special use. A folder you chose works everywhere like one marked Drafts: saves
  go there, Open Drafts Folder goes there, its messages show as drafts and open with Edit
  Draft, and the indicator's details show its own name.
- **When it saves:** 5 seconds after you stop typing, at least once a minute while you
  keep typing, on Ctrl+S, when you close the composer, when you change From (the draft
  then moves to that account's Drafts), and in the web client when the page is hidden
  (for example when you switch apps on a phone). An empty message is never saved. A
  draft larger than 5 MB (files kept from the saved copy and a forward's files included)
  is saved automatically at most every 2 minutes; the server tells WeMailIt the real
  wait, and the next automatic save comes then. A save you ask for (Ctrl+S, Save Draft on
  close, the page being hidden, leaving) is never held back by those 2 minutes, but the
  server takes such a save of a large draft at most every 10 seconds. When the server
  asks a save you asked for to wait a few seconds (up to 15), WeMailIt waits once and the
  indicator says so ("Saving In 10 Seconds"), not Could Not Save; Save Draft on close
  then closes once that save worked. A longer wait on close is said in the close
  question, and the draft is saved by itself when the wait is over. If a save fails, WeMailIt tries again after 30
  seconds, then every 2 minutes, while the composer is open; Try Again tries at once, and
  if that fails too the next try is again after 30 seconds, then every 2 minutes.
- **The indicator** in the composer says Saving…, Saved To Drafts with the time the
  server confirmed and the folder's name, Could Not Save (with the reason and Try Again),
  or Saved On This Device Only. Until a save is confirmed, the text stays where you typed
  it: in the desktop app, and in the open browser tab of the web client (never in browser
  storage).
- **Offline:** nothing is saved to the server while you are offline; the indicator says
  Saved On This Device Only. Closing the composer then asks: **Save Draft** keeps the
  draft in this window (it is not lost when the composer closes) and saves it to Drafts
  as soon as you are back online, as long as the app or the page stays open. Closing the
  page or the app while offline loses a draft that was never saved to the server, so
  WeMailIt asks first.
- **Closing the composer:** Save Draft saves and closes. If the save does not work, the
  question says so and offers Try Again, Discard Draft or Keep Writing; the composer
  never closes over a draft that is not saved.
- **Closing the window or signing out** (the desktop window's close button, Sign Out, or
  Sign In Again) first saves every open draft with changes. WeMailIt asks only when that
  does not work: **Close Anyway** or **Sign Out Anyway** leaves without them, and Keep
  Writing goes back.
- **Each save stores the whole message** as a new copy (marked `\Draft` and read), and
  only then the copy it replaces goes. The draft carries WeMailIt's own draft id and a
  revision number (`X-WeMailIt-Draft-Id`, `X-WeMailIt-Draft-Rev`), so WeMailIt can tell
  its own copy from anything else in the folder.
- **Changed elsewhere:** if another copy of the same draft is in Drafts (saved from
  another tab, device or program), nothing is overwritten or removed: both are kept,
  this one is saved as a new draft, and the composer says so: **This Draft Changed On
  Another Device**. You then choose:
  - **Keep Both** leaves both copies in Drafts (this one is already a separate draft),
    closes the note and says so: "Both Copies Are In Drafts."
  - **Keep My Copy** keeps this one and moves the other copy to Trash.
  - **Use The Other Copy** loads the other copy into this composer and moves yours to
    Trash.
  - **Compare Copies** shows both side by side: who each is to, the files, and the first
    lines that differ (what only one copy has is marked, and read out as "only in this
    copy"; a copy whose text simply ends earlier shows its last line). It has the same
    choices, and **Not Now** closes it without choosing.

  For both Keep My Copy and Use The Other Copy, your latest changes are saved first; if
  they cannot be saved, nothing is moved. While a choice runs, its buttons are greyed and
  do nothing, and the keyboard focus stays where it was. The copy you do not keep goes to
  Trash with its files, never deleted at once. The note that follows has **Undo**, which
  moves it back to Drafts, when the mail server names the copy's place in Trash;
  otherwise the note says it can be moved back from Trash. If either copy was saved
  again while you were choosing (also when the save of your latest changes finds it),
  nothing is moved: the comparison opens again with both copies as they are now ("The
  Other Copy Changed Again"), so WeMailIt never moves a copy you have not seen. If the
  other copy is gone meanwhile, nothing is moved and yours stays. A mail server that can
  neither move messages (`MOVE`) nor copy them safely (`UIDPLUS`) cannot do this: nothing
  is moved and the note says why. If the copy this composer saved last is gone (sent or
  deleted elsewhere), the text is saved as a new draft and the composer says so
  ("Removed From Drafts Elsewhere").
- **Files of a saved draft:** a draft opened from Drafts keeps its files in the copy on
  the server; each save asks the server to carry them over. If the server no longer has
  one (the file or the whole copy was deleted elsewhere), nothing is saved, the file
  stays listed, marked **Not In Drafts Any More**, and the composer says which file and
  what to do: attach it again, or remove it. Nothing is saved or sent until then, so no
  file disappears without a word. When the whole copy was gone, the next save is a new
  draft.
- **Replies and forwards** keep their link in the draft itself, in the standard headers
  (`In-Reply-To`, `References`, and `X-Forwarded-Message-Id` for a forward), so the link
  survives a restart and another device. A forward's files are copied into the draft on
  its first save, so it still works if the original is deleted later. A reopened reply
  or forward shows what it answers on its link line, with **Open Original** to read the
  original's text.
- **Limits:** the sending limits apply to drafts, so every draft can be sent; a draft
  needs no recipient. On a shared WeMailIt server, at most 120 draft saves per person in
  10 minutes, one at a time per draft. Opening drafts has its own, larger allowance, so
  it never uses up the saves.
- **Mailbox full:** if the server has no room, nothing is saved there; the draft stays
  in the composer and the composer says what to do.
- **Discard** of a saved draft moves it to Trash: "Draft Moved To Trash." with Undo; it
  is never deleted at once. Discard of a draft that was never saved on the server says
  "Draft Discarded." with Undo, which brings the text back into the composer.
- **Opening a draft:** in the Drafts folder, each saved draft is its own row (two drafts
  of the same conversation are two rows), showing who it is to, with a Draft tag. Edit
  Draft opens it in the composer with From, To, Cc, Bcc, the subject, the text, the files
  and the link to the original. Drafts written by other programs open the same way, as
  well as WeMailIt can read them; an encrypted or signed draft opens to read only. A
  draft already open in a composer is not opened twice: **Go To It** brings that
  composer forward. On a phone, a draft that cannot be opened says why.
- **After Send** the draft is removed only once the copy in Sent is saved; the toast
  says what became of it. If the copy in Sent could not be saved, the draft stays in
  Drafts as your copy, marked **Sent · Kept Here**. Choose it in Drafts: **Save To
  Sent** puts the message, exactly as it was sent, into Sent, and only then removes the
  draft. If that fails (for example the mailbox is full), the draft stays and the note
  says why; **Try Again** retries the same save, so Sent never gets the message twice,
  even when an answer was lost on the way. If the draft could not be removed yet (for
  example the connection was lost), it is marked **Sent · Removing** and WeMailIt tries
  again at the next sync. If another tab or device saved the draft again meanwhile, the
  message is in Sent but the draft is not removed and not tried again: it is marked
  **Sent · Now In Sent** in Drafts (also after a reload and on other devices), its
  preview says it stays because it changed elsewhere, and Save To Sent is no longer
  offered. Discard Draft moves it to Trash when you no longer need it. If another tab
  or device saved the draft again while it was being
  sent, nothing is removed and the toast says the draft was not removed. A send
  names the saved copy and its draft id; if the copy is gone or is no longer that draft,
  nothing is sent and the composer says so. The sent message gets its own new Message-ID
  and none of WeMailIt's draft headers.

### The Only Messages WeMailIt Removes For Good

Everywhere else, what you delete goes to Trash. Drafts have exactly two exceptions,
because the content is safe elsewhere:

1. **The copy this composer saved just before** (its direct predecessor), after the new
   copy is stored. Never another copy, never an older one, and never a copy saved from
   another tab, device or program: those are kept (see Changed Elsewhere above).
2. **The draft of a message just sent**, after its copy in Sent is saved. Save To Sent
   is the same case: the draft goes only once its copy is in Sent.

Keep My Copy and Use The Other Copy are not exceptions: the copy you do not keep goes
to Trash.

Both are removed with IMAP `REPLACE` when the server offers it, otherwise by marking that
one message deleted and removing it with `UID EXPUNGE` of its UID only. A server without
`UIDPLUS` cannot remove a single message: WeMailIt never uses a plain `EXPUNGE` there
(which would also remove messages other programs marked deleted), so the old copy is
moved to Trash, or, when the server cannot move messages either, kept in Drafts but
hidden: WeMailIt does not list it and never takes it for a copy changed elsewhere.

Before removing, WeMailIt checks that the message is still the copy it wrote: WeMailIt's
own record of that copy (account, folder, draft id and the copy's own random Message-ID),
and on the server exactly one `X-WeMailIt-Draft-Id` and one `Message-ID` with those
values; the copy is found by those headers. A draft of another program is never removed
this way: replacing or sending it moves it to Trash. If a check fails, nothing is removed
and the old copy is kept. A removal that could not be done (a lost connection) is tried
again, checked again, at the next sync.

## Send Later

A message can wait and go at a time you choose: see [Send Later And
Snooze](send-later-snooze.md). The web server sends it with your saved mailbox password,
at most once, and removes the copy in Drafts only after the copy in Sent is saved. Your
sending limits count every recipient of the scheduled copy, and the sender is always the
account's own address.

## Your Password

The same rules as for reading mail apply: passwords are never written to the local mail
store, to logs or to error messages.

## Not Supported Yet

- Saving large drafts without uploading their files again (IMAP `CATENATE`).
- Keeping drafts across a restart while offline: a draft that was never saved to the
  server lives only in the open app or page until the connection is back.
- Upload progress for a draft's files: a large save shows Saving… until it is done.
- Merging two copies of a draft word by word: Compare Copies shows both, and you keep
  one or both.
- Save To Sent for a draft sent before this version, or by the other app (the desktop
  app and a WeMailIt server each keep their own record of what was sent): it stays
  marked Sent · Kept Here, without the button.
- Save To Sent for every sent message whose copy in Sent failed: only a limited number
  of such messages are kept per account, the most recent ones. An older one loses Save
  To Sent and stays marked Sent · Kept Here, without the button.
- An outbox: sending while offline, or retrying later automatically. If sending fails,
  you try again yourself.
- Encryption and signatures (PGP, S/MIME).
- Sign-in with OAuth (for example Google or Microsoft 365 accounts that require it).
- Pictures inside a list item of a message you write: a picture is always its own line,
  so a list is ended where a picture is put and goes on after it. Pictures inside a
  quote stay in the quote.
- Read receipts and delivery status notifications.
