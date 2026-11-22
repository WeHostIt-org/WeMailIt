# The Mail Window

> **Web client: your own mail.** After you sign in, the web client shows the mail the
> WeMailIt server has synced for you. You can read it, download its attachments, and
> write, reply to and forward messages (see [Writing and Sending](#writing-and-sending)),
> search it (see [Searching](#searching)), and archive, delete (move to Trash) and flag
> it (see [Changing Mail](#changing-mail)).
>
> **Desktop app: your own mail once you add an account.** Add your mail account in
> First Time Setup or in **Settings → Accounts** (see
> [First Time Setup](first-time-setup.md#desktop-app-accounts)); the mail window then
> shows its mail after you press **Sync**, formatted messages included, and saves
> attachments where you choose (see
> [Your Mail in the Desktop App](#your-mail-in-the-desktop-app)). Until the app has an account it shows a
> built-in, fictional sample mailbox so you can see how the window works. Nothing in it
> is real mail; the status bar and the top bar both say **Sample Data**. Only the
> desktop app ever shows sample data.

## Layout

From left to right:

| Area | What it shows |
|---|---|
| Module rail | Mail, Calendar, Contacts, Tasks, Notes and, at the bottom, Settings. Only Mail is built; the others show a "Not Available Yet" page. |
| Top bar | New Message, the search box (see [Searching](#searching)), sync status (the **Sync** button in the web client), density, theme and your account. |
| Folder pane | All Inboxes and Flagged across accounts, then each account's folders, then tags (when there are any). Mailcow accounts in the sample data also show **Quarantine**: messages the Mailcow spam filter is holding. Click an account address to collapse or expand its folders. |
| Message list | Conversations in the chosen folder, grouped by date (Today, Yesterday, Earlier This Week, Last Week, then by month). A coloured stripe on the left of each row shows which account it belongs to. Filter with **All**, **Unread**, **Flagged** and **Files** (has attachments); switch between newest and oldest first with the sort button. |
| Reading pane | The open conversation: its messages, attachments and a quick reply box. Click a message header to expand or collapse it. The two newest messages start expanded. A new message is written here too, and a reply below the conversation. |
| Contact sidebar | The main person in the conversation: details, upcoming events with them and recent conversations. Collapse it with the panel button at its top; it starts collapsed in windows narrower than 1280 pixels. |
| Status bar | Connection and storage, how many conversations are listed and the engine version. |

## Your Mail in the Web Client

**Where it comes from.** The WeMailIt server keeps a copy of your mail and syncs it
with your mail server when you ask. Your mailbox is added when you sign in with your
Mail Account, if the administrator allows that (see [Signing In](signing-in.md)).
You only ever see your own mailboxes; administrators too see only their own.

**Sync.** The sync chip in the top bar says when your mail was last synced ("Synced ·
10:32", or "Not Synced Yet"). Press it to sync every mailbox now; it says "Syncing…"
meanwhile, and the folders and lists reload afterwards. Nothing is synced in the
background yet, so press Sync to see new mail. The chip says so when:

| Chip | Meaning |
|---|---|
| Still Syncing on the Server | The sync takes longer than 20 seconds and continues on the server. Press Sync again in a while. |
| Partly Synced · Sync Again for More | The sync stopped at its time or message limit; the next one continues. |
| Some Folders Not Synced | Some folders failed; they are tried again next time. Point at the chip for details. |
| Sync Failed | Point at the chip for the reason: too many syncs in a short time (wait), the mail server cannot be reached, or the mail server no longer accepts your saved password (sign in with your Mail Account again). |
| Password Needed | Desktop app: the mail server no longer accepts the saved password of one of your accounts (also after a restart). Press the chip for **Change Password**, which opens over the mail window, or **Sync Again**. The other accounts keep syncing. |

A person can sync at most 20 times in 5 minutes, one sync at a time.

**Empty states.** "No Mailbox Yet" means no mailbox is connected to your WeMailIt
account (for example you signed in with a WeMailIt password). "Not Synced Yet" means
your mailbox was added but has never been synced: press Sync.

**What is shown.**

- Folders of each mailbox (Inbox, Drafts, Sent, Archive, Junk, Trash, then the others).
  **All Inboxes** combines the inboxes; **Flagged** shows flagged conversations from all
  folders except Junk and Trash. There are no tags and no Quarantine for these mailboxes
  yet, so neither is shown.
- Each folder lists its newest 100 conversations.
- **Formatted (HTML) messages** are shown with their formatting, in a box of their own
  inside the message. The server first removes everything that could run code, track
  you or pretend to be WeMailIt (scripts, forms, embedded pages, style sheets, most
  styling), and the box is locked down so that nothing in it can reach WeMailIt or your
  sign-in. What stays: text, headings, lists, tables, links, colours and simple
  formatting, and pictures sent inside the message (PNG, JPEG, GIF or WebP).
  - **Remote images are always blocked**: pictures the sender would load from the
    internet (often used to see when and where you read a message) are not loaded. The
    message says how many were blocked, for example "3 remote images blocked to protect
    your privacy." There is no button to load them yet. Embedded pictures that are
    missing, of another type (such as SVG), too large (in bytes, or in size: more than
    40 megapixels or 8192 pixels on a side), animated with too many frames, or that
    cannot be read are left out and counted too ("could not be shown"), as are
    pictures past 100 megapixels for the whole message and every picture after the
    first 2000 in one message.
  - **Links** open in a new browser tab, only when they are web (`http://`, `https://`)
    or email (`mailto:`) links. Point at a link to see its real address in the browser's
    status bar. Links to anything else, and very long links, are removed (their text
    stays). An email link keeps only its address: a subject, text or copies the
    sender filled in are dropped, so writing to that address starts an empty message.
    An email link to several people, or to an address with unusual characters, is
    removed (its text stays).
  - Table cells spanning very many columns or rows are shown spanning at most 100
    columns or 1000 rows.
    Tooltips (the text shown when you point at something) are removed from the
    formatting, so a tooltip cannot pretend to be where a link goes.
  - Text the sender hides with formatting (for example white on white) stays hidden,
    as in other mail programs.
  - The box has a fixed height; scroll inside it, or drag its lower right corner to
    make it taller. Press Tab to move into it and through its links.
  - When a message's formatting is too large or too complex to show safely, took too
    long to prepare, or could not be made safe, its **plain text** is shown instead with
    a short note saying why. The raw HTML is never shown. The server remembers this for
    a while, so opening the message again is quick; "took too long" is remembered for
    only a few seconds, since the server may just have been busy, so opening the
    message again shortly after tries once more.
  - If you open very many formatted messages in a short time (more than about 60 in a
    minute), or the server is preparing many messages at once, the next ones show their
    plain text with the note "The server is busy…"; open the message again a moment
    later to see its formatting. Messages you already opened recently are not affected.
  - There is no switch between the formatted and the plain-text version yet.
- Messages without formatting are shown as plain text, as before.
- **Attachments** are listed by name and size under the message. Click one to download
  it: your browser saves it as a file (it is never opened or shown inside WeMailIt), the
  message is not marked as read, and the chip says "Downloading…" meanwhile. One
  attachment can be at most **40 MB** (the administrator can change this with
  `WEMAILIT_MAIL_MAX_ATTACHMENT_MB`); a larger one, one tried while several downloads
  are still running, or more than 60 downloads in a minute, shows the reason under the
  attachments instead. **Save All** and previewing attachments are not available yet.
  Downloads (and all other mail) are handed out only to WeMailIt's own page: a link in
  a message, or on another site, that points at an attachment's address is refused, so
  a message cannot make your browser download one of your attachments for you.
- **Attachment names** are shown, read out by screen readers, offered for saving and
  listed under Forward only after cleaning, the same way on the server and in the web
  client (both are tested with the same cases, `api/file-name-vectors.json`): control
  and invisible characters (zero-width, bidirectional controls that could disguise
  `fdp.exe` as `exe.pdf`, tag and filler characters, variation selectors, the combining
  grapheme joiner, the deprecated shaping controls, line separators) and
  `/ \ : * ? " < > |` become `_`; each run of spaces becomes one space; leading and
  trailing dots and spaces go; a Windows device name (`CON`, `nul.txt`, `COM1`, `LPT9`,
  `COM¹`, `LPT³`, `CONIN$`, `CONOUT$`…) gets a leading `_`; a name longer than 120 characters is shortened, keeping an
  extension of up to 16 characters, and trimmed again. A name with nothing usable left
  is `attachment`.
- **Slow downloads end.** The server gives each download 60 seconds plus one second per
  64 KiB of the file (about 11 minutes for 40 MB) to be taken; a browser that reads more
  slowly is cut off and the download fails (try again on a better connection). The
  server closes the connection after each download, so a slow download cannot be kept
  alive by sending further requests on the same connection. Downloads
  are whole files only: the server does not support ranges (`Accept-Ranges: none`), so
  an interrupted download starts again from the beginning. `HEAD` is not supported
  (`405`), so asking for the size never downloads the attachment from the mail server.
- The contact sidebar shows the person's address only: there is no address book yet.
- The status bar says "Mail Synced by WeMailIt Server (IMAP) · Read And Send", and the
  time of the last sync. Storage use is not shown, because it is not known yet.

If something cannot be loaded, the list or reading pane says why, for example "Your
session has ended. Sign in again." A recovery sign-in cannot open mail; the window says
so.

## Your Mail in the Desktop App

Once the desktop app has an account, the mail window works as described above for the
web client, with your computer doing the server's part. The differences:

- **Formatted (HTML) messages** are cleaned on your computer, in the same way and with
  the same limits as on the server, and shown in the same locked-down box. Remote
  images are always blocked; there is no button to load them. When many messages are
  being prepared at once, the note says "WeMailIt is busy…" instead of "The server is
  busy…".
- **Clicking a link** in a message never opens a page inside WeMailIt and never opens a
  new WeMailIt window. A web link (`http://` or `https://`) opens in your default
  browser; an email link (`mailto:`) opens a new message in your default mail program.
  Nothing else opens: links to files on your computer or a network share, scripts and
  every other kind of link do nothing. Web links to your own computer (`localhost`,
  `127.0.0.1`, `[::1]` and the like), email links that carry a subject, copies or
  other extras (`mailto:…?subject=…`), very long links (over 2048 characters),
  links with a user name or password in them, and links with unusual characters (a
  server name with anything but letters, digits, dots and dashes, or characters such
  as `"`, `|`, `^`, `<`, `>` or spaces in the address) do nothing either. At most a few
  links open at once, then about one a second; more clicks in a row are ignored. The
  WeMailIt window itself never goes to another page, and is never sent to the browser.
- **Odd server names in links** (in the web client too): a web link whose server name
  has anything but letters, digits, dots and dashes (an underscore, `!`, `~`…) is
  removed when the message is cleaned, and its text stays. International names are
  kept in their `xn--` form.
- **Attachments**: click one and WeMailIt's own **Save** dialog opens, usually in your
  **Downloads** folder, with the attachment's name filled in. Choose any folder and
  name and press Save; Windows asks first if a file of that name is already there. The
  file is saved exactly where you chose and is never opened or run. Press Cancel to
  save nothing; that is not an error. The name filled in is cleaned as described under
  **Attachment names** above, so it is always a plain file name that Windows accepts.
- **Saving is all or nothing.** WeMailIt first writes the attachment to a temporary
  file in the folder you chose (its name starts with `.wemailit-` and ends with
  `.part`) and gives it your chosen name only once it is complete. If saving fails, the
  temporary file is removed, a file you already had under that name is left as it was,
  and the reason is shown under the attachments (for example "The attachment could not
  be saved there. Choose another folder and try again."). Closing the window while a
  file is being written does not cut it off: WeMailIt finishes first.
- **Saved attachments are marked as coming from the internet** (the "Mark of the Web",
  as for a file your browser downloads), so Windows SmartScreen and Office's Protected
  View treat them with the same care. On a drive that cannot hold the mark (for example
  a USB stick formatted FAT32 or exFAT) the file is saved without it.
- **Limits**: as on the server, an attachment can be at most **40 MB**, at most two are
  saved at once and at most 60 a minute, and saving an attachment does not mark its
  message as read. **Save All** and previews are not available yet.

## Writing and Sending

In the web client, **New Message** (top bar) opens the composer in the reading pane.
**Reply**, **Reply All** and **Forward** (reading pane toolbar), or clicking into the
quick reply box, open it below the conversation; switch between the three at the top
of the composer. What happens when a message is sent, and the limits, are described in
[Sending Mail](sending.md).

- **From**: choose which of your mailboxes sends the message. It is always sent from
  that mailbox's own address. The list has the mailboxes the window shows: after a
  Mail Account sign-in, only those at the mail server that checked your password (see
  [Signing In](signing-in.md#when-the-mail-server-changes)).
- **To, Cc, Bcc**: type addresses and end each with a comma, semicolon, Enter or Tab;
  each becomes a chip. Suggestions come from people in your mail ("From Your Mail").
  An incomplete address stays as a red chip and blocks sending; select it to edit it.
  **Cc** and **Bcc** add those rows. Reply goes to the sender; Reply All adds everyone
  else on the original except you; Forward starts empty.
- **Subject**: replies get "Re:", forwards "Fwd:", never twice. Sending without a
  subject asks first.
- **Formatted or Plain Text**: Formatted offers bold, italic, underline, bulleted and
  numbered lists, quotes, links and Clear Formatting; a plain-text version is always
  sent along. Plain Text sends text only. Links can only be web (`https://`,
  `http://`) or email (`mailto:`) addresses. Pasted text keeps only these kinds of
  formatting; anything else (images, colours, fonts, scripts) is removed.
- **The original** is quoted below a reply or forward as plain text, collapsed; Show
  Quoted Message shows it. Forwarding includes only the original's text: including its
  attachments is **not available yet**. **Send** stays unavailable until the original
  has loaded, so a reply never goes out without its quote by accident; pointing at it
  or reading it with a screen reader says why. If the original cannot be loaded, the
  composer says "The Quoted Message Is Not Included" (or "The Original Message Is Not
  Included" for a forward) with the reason, and Send works again: the message then goes
  out without the original. The same happens when the conversation itself could not be
  loaded or has no messages: the composer says why, and Send works.
- **Attachments**: Attach or drag files onto the message. The composer shows each
  file's size and the total against the server's limits, and says what to remove when
  something is too large; the message cannot be sent until it fits. If the message
  mentions an attachment ("attached") but has none, it asks before sending.
- **Drafts are kept only in this browser tab.** A message you are writing survives
  switching conversations, modules and the pop-out window, but is gone when you send or
  discard it, sign out, reload or close the tab. Nothing is saved to the server or the
  browser's storage; the composer says "Kept In This Tab".
- **Pop Out** (the arrow button at the top right, or Shift+Ctrl+O) shows the message in
  a larger window on top of the mail window; the same button or shortcut brings it back.

**While and after sending.** The composer shows "Sending To … Recipients…" and cannot
be edited meanwhile. Then:

| You see | Meaning |
|---|---|
| Message Sent / Reply Sent | The mail server accepted it for every recipient. The note says whether the copy is in Sent. |
| Sent To 2 Of 4 Recipients | Some recipients were refused; the card lists each recipient with the server's reason. Nothing more is sent automatically. |
| Not Sent: … | Nothing was sent (every recipient refused, sign-in refused, the mail server cannot be reached, too large, too many messages in a short time, server busy, or no password is saved for the mailbox because the mail server refused it or the administrator changed the mail server). Your message stays in the composer; fix it and press Send again. |
| May Have Been Sent | The connection dropped after the message was handed over, so WeMailIt cannot tell. There is no Send button then: look in Sent, or ask a recipient, before writing it again. |

## Changing Mail

The reading pane's toolbar changes the open conversation:

| Control | What it does |
|---|---|
| **Archive** (E) | Moves the conversation to its account's Archive folder. If the account has no Archive folder, it says "This account has no Archive folder." and nothing changes. |
| **Delete** (Delete key) | Moves the conversation to its account's Trash folder. Nothing is ever deleted permanently: in Trash, Delete says "These messages are already in Trash. WeMailIt does not delete mail permanently." |
| **Flag** | Flags the conversation, or removes the flag. The button shows whether it is flagged. |

- **Only this folder.** A conversation stands for its messages in the folder you are
  looking at: archiving a conversation from the Inbox leaves your reply in Sent where it
  is. In **All Inboxes**, **Flagged** and search results, it is the folder the
  conversation is listed from.
- **At once, and taken back if refused.** The change shows immediately: an archived or
  deleted conversation leaves the list, the next one opens and the keyboard focus moves
  to it in the list. If the mail server refuses the change (for example a read-only
  folder) or cannot be reached, the conversation comes back as it was and the reason is
  shown under the toolbar, for example "Cannot move this conversation to Trash: The mail
  server cannot be reached right now." Close the message with its **Dismiss** button.
- **Partly done is said so.** If only some of a conversation's messages could be
  changed, the message says how many, for example "1 of 2 messages could not be moved to
  Archive.", and the list is loaded again to show the messages as they are now. If the
  connection to the mail server was lost in the middle of a move, it says that those
  messages may still be here and that the next sync shows where they are.
- **Marking read.** Opening a conversation does not mark it read at once. When you keep
  a conversation you opened for about a second, its messages in that folder are marked
  read on the mail server. Passing over it quickly (with the arrow keys and Enter, or by
  clicking on to the next one) leaves it unread. The conversation the list opens for you
  when it loads, and the one that opens after Archive or Delete, are not marked read
  until you choose them (click them, or press Enter on them). If marking read fails, the
  conversation simply shows as unread again, without a message.
- **Folder counts** are loaded again after each change.
- **Which conversation E and Delete change.** In the list, the conversation whose row
  has the keyboard focus (which may not be the open one: the open one then stays open).
  In the reading pane, the open conversation, once you have chosen it (or it opened after
  Archive or Delete); the conversation shown only because the list opened it for you is
  not changed by a key press (use the toolbar button). Anywhere else (the folder list,
  the list's filter buttons, the page outside both panes) the keys do nothing.
- E and Delete do nothing while you type in a text field (the search box), while the
  composer is open, or while a dialog is open.
- **Not available yet:** **Move To** (choosing any folder), Mark Unread, Junk and Not
  Junk, Tag, **More Actions**, **Open in New Window**, choosing several conversations at
  once, and undoing a change (move the conversation back by hand instead). The server can
  already mark unread, move to any folder, and mark as junk or not junk; see
  [Mail Sync](mail-sync.md#changing-mail) for how changes are made on the mail server.

In the desktop app's sample data, Archive, Delete, Flag and marking read change the
sample mailbox in memory only, until the app is closed; the personal sample account has
no Archive folder.

## Searching

Type in the search box at the top (or press **Ctrl+K** to go there). The search runs
when you pause typing, or at once when you press **Enter**. The message list then shows
the conversations that match, newest first, under **Results For "…"** with how many
there are and where WeMailIt looked; the words found are shown in bold in each row.
**No Results** means nothing matched. Click a result (or move to it and press Enter)
to open it in the reading pane. **All**, **Unread**, **Flagged**, **Files** and the
sort button work on the results too.

Press **Escape** in the search box, or delete what you typed, to go back to the folder
you were in. Choosing another folder also ends the search.

**What is searched.** In the web client, the mail the WeMailIt server has synced for
you, in your own mailboxes only. It looks at the subject, the names and addresses of
the sender and the recipients (To and Cc), and the start of each message's text. The
whole text of a message is searched once you have opened it, as long as the server
keeps its copy of the full message (up to 512 MB of opened messages per mailbox by
default; the ones opened longest ago are removed first). Bcc, attachment names and
attachment contents are not searched. Mail that is not synced yet is not found: press
Sync first. The desktop app searches its sample data the same way.

**Junk and Trash** are left out, so spam does not fill your results. To search them,
open Junk or Trash first and search from there: the search then covers only that
folder.

**How words match.** Type plain words: every word must appear, and the last word also
finds longer words it starts (`quart` finds "Quarterly"), so you can search as you
type. Upper and lower case do not matter, and neither do accents on Latin letters
(`muller` finds "Müller"; accents on Greek letters do count). Punctuation splits words:
`bob@example.org` finds that address. There are no search operators: `OR`, quotes,
`*` or `-` are ordinary text. A search can have at most 200 characters and 10 words.
Languages written without spaces between words (such as Chinese or Japanese) are only
found by whole runs of text, not by single words inside them.

**Limits.** At most 100 results are shown (the newest; the heading then says "Newest
100 Of …": add words to narrow the search). A search that would take too long is
stopped, with "This search takes too long. Add more words, or longer ones." Each person
can run 2 searches at once and 120 a minute, and the server runs at most 2 searches
at a time for everyone together (when it is busy you see "The server is running many
searches right now"). What you search for is sent in the body of the request, not in
the web address, so it does not appear in the address bar, browser history or the
addresses a proxy logs. WeMailIt never writes it to its own log or audit log; a proxy
set up to record request bodies would see it, like any other mail you open.

**Not available yet**: searching on the mail server itself (IMAP SEARCH, for mail
that is not synced), searching contacts and events, and advanced search (**More
Filters**, for example by date or by sender only).

## What Works Today

You can browse folders, filter and sort the list, search, open conversations, expand
and collapse messages, sync (web client), write, reply to and forward messages (web
client), download attachments (web client) or save them where you choose (desktop app), archive, delete (move to Trash) and flag
conversations, collapse the contact sidebar, and change the theme and density. With the desktop app's sample data you can also browse tags;
its attachments cannot be downloaded.

Everything else is visible but **not available yet**: More Filters (advanced search),
Tag, More Actions, Open in New Window, Save All and previewing attachments, contact actions, and
reviewing quarantined messages. With the desktop app's sample data New Message, Reply, Reply All, Forward and the quick reply
box are not available yet, and neither is the account button; in the web client the
account button opens a menu with your name, email address and **Sign Out** (see [Signing In](signing-in.md)). These controls are marked
as unavailable for assistive technology and show "Not Available Yet" when you point at
them or move the keyboard focus to them. Pressing them does nothing.

## Theme and Density

- **Theme**: the sun, moon or screen button in the top bar opens a menu with **Follow
  System**, **Light** and **Dark**. Follow System (the default) matches your operating
  system's light or dark setting and changes with it.
- **Density**: **Comfortable** shows avatars and a preview line for each conversation.
  **Compact** fits more on screen: two-line rows without avatars or previews, and tighter
  spacing everywhere.

WeMailIt remembers both choices on this computer and browser. If the browser blocks site
storage (for example in a private window), the choice applies until you close the window.

## Keyboard Shortcuts

| Keys | Action |
|---|---|
| Tab, Shift+Tab | Move between areas and controls. The focused control always shows a cyan outline. |
| Down Arrow or J | Move to the next conversation in the list |
| Up Arrow or K | Move to the previous conversation |
| Home, End | Move to the first or last conversation |
| Enter or Space | Open the focused conversation in the reading pane |
| E | Archive the open conversation (not while typing) |
| Delete | Move the open conversation to Trash (not while typing) |
| Ctrl+1 to Ctrl+5 | Switch to Mail, Calendar, Contacts, Tasks or Notes |
| Ctrl+K | Go to the search box; in the composer's message text, Insert Link |
| Enter in the search box | Search now, without waiting |
| Ctrl+Enter | Send (in the composer) |
| Escape | In the search box, end the search and go back to the folder; close the theme menu; in the composer, close a menu or suggestions, then close the message (asks first if it has text) |
| Shift+Ctrl+O | Pop the composer out, or bring it back |
| Ctrl+B, Ctrl+I, Ctrl+U, Ctrl+Space | Bold, italic, underline, clear formatting (Formatted messages) |
| Ctrl+Shift+8, Ctrl+Shift+7, Ctrl+Shift+9 | Bulleted list, numbered list, quote (Formatted messages) |
| Up/Down Arrow in the theme menu | Choose a theme option; Enter selects it |

In a web browser some Ctrl shortcuts (such as Ctrl+1) may switch browser tabs instead;
they work in the desktop app.

The message list is a single Tab stop: Tab moves into it at the open (or last focused)
conversation, and the arrow keys move within it. Moving the focus does not open a
conversation; Enter does.
