# The Mail Window

> **Web client: your own mail.** After you sign in, the web client shows the mail the
> WeMailIt server has synced for you. You can read it, download its attachments, and
> write, reply to and forward messages (see [Writing and Sending](#writing-and-sending)),
> search it (see [Searching](#searching)), and archive, delete (move to Trash), mark as
> junk, move to any folder, mark read or unread and flag it, one conversation or several
> at once (see [Changing Mail](#changing-mail)).
>
> **Desktop app: your own mail once you add an account.** Add your mail account in
> First Time Setup or in **Settings → Accounts** (see
> [First Time Setup](first-time-setup.md#desktop-app-accounts)); the mail window then
> shows its mail after you press **Sync** (or after its first sync in the background,
> which follows within a minute (10 to 55 seconds after you add it) and then every few minutes), formatted messages included, and saves
> attachments where you choose (see
> [Your Mail in the Desktop App](#your-mail-in-the-desktop-app)). Until the app has an account it shows a
> built-in, fictional sample mailbox so you can see how the window works. Nothing in it
> is real mail; the status bar and the top bar both say **Sample Data**. Only the
> desktop app ever shows sample data.

## Layout

From left to right:

| Area            | What it shows                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| --------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Module rail     | At the top of the dark side column: the WeMailIt name, **New Message**, and a row of buttons for Mail, Calendar, Contacts, Tasks, Notes and Settings. Mail, Calendar and Contacts are built; Tasks and Notes show a "Not Available Yet" page.                                                                                                                                                                                                                                                                                                                                                                                                                          |
| Top bar         | **Send And Receive**, the search box (see [Searching](#searching)), sync status (the **Sync** button in the web client), density, theme and your account.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| Folder pane     | Under the module buttons: All Inboxes and Flagged across accounts, then each account's folders, then tags (when there are any). Mailcow accounts in the sample data also show **Quarantine**: messages the Mailcow spam filter is holding. The dot by an account's address has the account's own colour; the colours are all different for up to twelve accounts, then start again. Click an account address to collapse or expand its folders. Folders inside folders are indented one step per level (up to four), named by their own part of the path; screen readers hear the level ("Renewals, level 4"). A folder that only holds other folders is shown greyed. |
| Message list    | A headline with the folder's name and how many are unread, then the folder's conversations, grouped by date (Today, Yesterday, Earlier This Week, Last Week, then by month). An unread conversation has a dot beside the avatar, in its mailbox's colour. Filter with **All**, **Unread**, **Flagged** and **Files** (has attachments); switch between newest and oldest first with the sort button.                                                                                                                                                                                                                                                                   |
| Reading pane    | The open conversation: a box with its subject, the people in it and its tags, then its messages, attachments and a quick reply box. Click a message header to expand or collapse it. The two newest messages start expanded. A new message is written here too, and a reply below the conversation.                                                                                                                                                                                                                                                                                                                                                                    |
| Contact sidebar | When two or more other people take part, a small picture of everyone in the conversation and you. Then the main person: details, upcoming events with them and recent conversations. Collapse it with the panel button at its top; it starts collapsed in windows narrower than 1280 pixels.                                                                                                                                                                                                                                                                                                                                                                           |
| Status bar      | Connection and storage, how many conversations are listed, the engine version, and the vacation reply when it is on, has ended or could not be checked.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |

### The Vacation Reply Bar

While a [vacation reply](vacation-reply.md) is on, a bar across the top of the message
list and the reading pane says so, with **Edit** (opens Settings → Vacation Reply for
that account) and **Turn Off**. It cannot be closed while the reply is on. On a phone
the bar sits above the list, with **Turn Off** and then **Edit**. The bar also shows
when a reply has ended, when one is set in another program, and when WeMailIt could not
check the reply (**Vacation Reply Could Not Be Checked**, with **Retry**).

## Your Mail in the Web Client

**Where it comes from.** The WeMailIt server keeps a copy of your mail and syncs it
with your mail server when you ask and in the background. Your mailbox is added when
you sign in with your Mail Account, if the administrator allows that (see
[Signing In](signing-in.md)), or when you link it in **Settings → Mail Accounts** (see
[Linking Your Own Mailbox](sign-in.md#linking-your-own-mailbox)).
You only ever see your own mailboxes; administrators too see only their own.

**Send And Receive.** Press **Send And Receive** beside New Message, or **F9**, to check
every mailbox for new mail now. It is there in Mail, Calendar and Contacts; a narrow
window shows only its icon, and on a phone it is the icon at the top right of the list.
Messages you send leave at once and do not wait for it. The sync chip on the right says
when your mail was last synced ("Synced · 10:32", or "Not Synced Yet") and can be pressed
for the same thing; it says "Syncing…" meanwhile, and the folders and lists reload
afterwards. New mail in the Inbox also arrives by itself, usually within seconds. While you use WeMailIt your
mailboxes are also synced in the background every few minutes (see
[Background Sync](mail-sync.md#background-sync)), as often as you choose in
**Settings → Mail** (or only when you press Sync); the default follows the server's own
interval, is named by it ("Every 5 Minutes" on a default server) and is marked
Recommended. The chip's icon turns while such a sync runs (its words and tooltip stay).

**When the window loads again.** The window asks every 10 seconds whether a
background sync changed your mail. That ask keeps background sync going while the window
is in view, but not your session: left alone, it is still signed out after 12 hours. Only when a sync
changed your stored mail (not when it found nothing new, and not after your own
actions) do the folder counts and the list load again, once that sync has ended; the
open conversation and a reply you are typing are left alone, also the focus and the
caret. The rows you are looking at keep their place, and **N New Messages** above the
list goes to the new ones; another folder, filter, sort or search starts at the top. A
new reply in the open conversation is added collapsed and marked **New**, with **1 New
Message Below** above the quick reply. A conversation moved or deleted in another mail
program stays open with a note until you leave it. A failed automatic reload keeps
what is shown, silently; only the first load and a Sync you press show an error.

The chip says so when:

| Chip                                | Meaning                                                                                                                                                                                                                                                                                                                 |
| ----------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Still Syncing on the Server         | The sync takes longer than 20 seconds and continues on the server. Press Sync again in a while.                                                                                                                                                                                                                         |
| Partly Synced · Sync Again for More | The sync stopped at its time or message limit; the next one continues.                                                                                                                                                                                                                                                  |
| Some Folders Not Synced             | Some folders failed; they are tried again next time. Point at the chip for details.                                                                                                                                                                                                                                     |
| Sync Failed · 10:20                 | A Sync you pressed failed. Press the chip for the reason (too many syncs in a short time, the mail server cannot be reached, or it no longer accepts your saved password), when mail last synced and when it is tried again, and **Sync Again**.                                                                        |
| 1 Account Not Synced                | A background sync of that account failed. Press the chip for which account, when it is tried again, which accounts did sync, and **Sync Again**. The account's heading in the folder pane has a warning mark.                                                                                                           |
| Sign In Again                       | Web: the mail server no longer accepts the saved password of your account, so it is not synced in the background. Press the chip for **Sign In Again**. Shown also while other accounts sync; the account's heading has a key mark.                                                                                     |
| Password Needed                     | Desktop app: the mail server no longer accepts the saved password of one of your accounts (also after a restart). Press the chip for **Change Password**, which opens over the mail window, or **Sync Again**. The other accounts keep syncing, and the chip stays while they do; the account's heading has a key mark. |
| Offline · Synced 10:20              | No connection. Pressing it still tries once; when the connection is back the window syncs at once (unless you chose Only When I Press Sync).                                                                                                                                                                            |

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
  - **Remote images are blocked**: pictures the sender would load from the internet
    (often used to see when and where you read a message) are not loaded when you open
    a message. A strip above the message says how many were blocked, for example "3
    remote images blocked to protect your privacy.", and offers **Load Images**. See
    [Loading Remote Images](#loading-remote-images) below. Embedded pictures that are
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
- **Attachments** are listed by name and size under the message. Images the formatted
  message shows itself (inline parts with a Content-ID, used by `cid:`) are not listed;
  a file sent inline without a Content-ID is. Click one to download
  it: your browser saves it as a file (it is never opened or shown inside WeMailIt), the
  message is not marked as read, and the chip says "Downloading…" meanwhile. One
  attachment can be at most **40 MB** (the administrator can change this with
  `WEMAILIT_MAIL_MAX_ATTACHMENT_MB`); a larger one, one tried while several downloads
  are still running, or more than 60 downloads in a minute, shows the reason under the
  attachments instead. Previewing attachments is not available yet.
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
- **Save All** appears next to the attachments when a message has two or more (with one,
  its chip already downloads it; pictures shown in the text have their own Save All under
  Pictures In This Message). It downloads one file, **attachments.zip**, with every listed
  attachment in it:
  - The server only puts the files into the ZIP as they are; nothing is compressed and
    nothing is ever unpacked on the server. There are no folders inside it.
  - Names inside the ZIP are cleaned as described under **Attachment names**, and made
    unique ignoring upper and lower case: if two attachments are both called `photo.jpg`,
    the second is `photo (2).jpg` in the ZIP, and the line under the attachments says so.
    No name in it can unpack outside the folder you unpack it into.
  - **Limits**: at most **40 MB** together and at most **100** files. Above that, Save All
    is greyed and says why ("These attachments are 52.4 MB together, more than one ZIP
    holds"), and you can still download the attachments one at a time. The server also
    keeps to the one-attachment limit above: if the administrator set it lower than
    40 MB, the page cannot know that beforehand, so the button is offered, and when the
    server answers that the ZIP is too large the button turns greyed with that reason
    (there is no Try Again, since it could not work).
  - Greyed, the button can still be reached with the keyboard and a screen reader reads
    it with its reason; pressing it does nothing.
  - It counts as one download (two at once, 60 a minute, as above), and does not mark the
    message as read. While the server prepares it the button says "Preparing ZIP…".
  - An attachment that cannot be read from the message is left out; the ZIP still
    downloads, and the line under the attachments names what is missing so you can try
    its chip on its own.
  - If the ZIP cannot be prepared (for example the mail server does not answer in time),
    nothing is downloaded and **Try Again** is offered.
  - Without a connection Save All is greyed ("Needs A Connection").
  - On a phone, the attachments are listed one per row and **Save All** is a full-width
    button under them, with its line under it.
- **Slow downloads end.** The server gives each download 60 seconds plus one second per
  64 KiB of the file (about 11 minutes for 40 MB) to be taken; a browser that reads more
  slowly is cut off and the download fails (try again on a better connection). The
  server closes the connection after each download, so a slow download cannot be kept
  alive by sending further requests on the same connection. Downloads
  are whole files only: the server does not support ranges (`Accept-Ranges: none`), so
  an interrupted download starts again from the beginning. `HEAD` is not supported
  (`405`), so asking for the size never downloads the attachment from the mail server.
- The contact sidebar names the person as the message list and the sender's card do
  (your saved name, or the name they give unless it warns), always with their address,
  and says whether they are in your contacts. Its New Message button writes to them;
  Call and New Event are not available yet.
- The status bar says "Mail Synced by WeMailIt Server (IMAP) · Read And Send", and the
  time of the last sync. Storage use is not shown, because it is not known yet.

If something cannot be loaded, the list or reading pane says why, for example "Your
session has ended. Sign in again." A recovery sign-in cannot open mail; the window says
so. After single sign-on without a connected mailbox it says why there is no mail, and
connects it when it can (see
[Mail For Single Sign-On People](sign-in.md#mail-for-single-sign-on-people)). Where that is
not possible it says "No mailbox is connected to your account yet", and what to do: with a WeMailIt password, sign in with it and add the
mailbox in Settings → Mail Accounts; otherwise ask the administrator.

### Loading Remote Images

Press **Load Images** in the strip above a message to show its remote pictures, for
that one message only:

- **WeMailIt fetches the pictures, not your browser.** The server (or, in the desktop
  app, WeMailIt on your computer) fetches them from the sender's sites and shows the
  message again with the pictures inside it. Your browser never contacts those sites.
  The strip says what that means: on the web the sender can see that you opened the
  message, and when, and sees the WeMailIt server's address, not yours; in the desktop
  app they also see your internet address.
- **For this message only, and not remembered.** Other messages stay blocked, and this
  one is blocked again when you open it again later, unless you choose **Always Load
  From …** (see [Always Load From A Sender](#always-load-from-a-sender) below).
- **Never in Junk.** In the Junk folder the strip says "Images are never loaded in
  Junk." and has no button: junk mail often uses pictures to check that your address
  is read. Press **Not Junk** first if the message is not junk.
- **Limits.** WeMailIt fetches at most 50 different pictures for one message (the rest
  stay blocked, and the strip says so), within 15 seconds. Only PNG, JPEG, GIF and
  WebP pictures are shown (never SVG), with the same size limits as embedded pictures.
  Pictures are fetched only from public internet addresses with ordinary web
  addresses (`http` or `https`, the usual ports), never from your own network, never
  from an `https` address that redirects to a plain `http` one, and on a server never
  from the addresses its administrator lists in `WEMAILIT_IMAGES_DENY` (see
  [Install](install.md)). A site that accepts the request and then sends nothing, or
  sends the picture very slowly, is given up after about 5 seconds.
- **Fair to everyone.** So that one person, or many messages, cannot flood a site or
  keep the pictures of others waiting, WeMailIt fetches at most 300 pictures a minute
  for one person (redirects included; about ten newsletters of 30 pictures), at most
  20 redirects for one message, and at most 600 requests a minute to one site from the
  whole server. Reading normally never comes near these. A picture held back by them
  is not asked for at all; the strip says "held back by WeMailIt's limits on fetching
  pictures" and **Try Again** a minute later loads it.
- **When some fail**, the strip says how many and why (not found, not a picture type
  WeMailIt shows, too large, the site did not answer in time, or held back by the
  limits above) and offers **Try Again**, which fetches only the ones that failed.
  When WeMailIt is busy loading other messages' pictures, nothing is fetched and the
  strip says so; try again in a moment.
- **Kept briefly.** The pictures are kept in the server's (or the app's) memory for
  up to 10 minutes so that Try Again fetches only what failed; they are dropped at
  once when you sign out, or when the account is removed or pointed at another mail
  server.
- While the pictures load, the message stays readable; the message is shown again once
  with all the pictures in place.

### Always Load From A Sender

Next to **Load Images**, a message can offer **Always Load From news@example.com**. Press
it and that sender's remote images load by themselves whenever you open one of their
messages (with Load Images, so everything above still applies). The strip then says
"Remote images loaded, because you chose to always load them from …", with **Stop
Loading From This Sender**.

- **Only for a sender your mail server confirmed.** WeMailIt offers it only when your
  own receiving mail server checked the message and recorded, in exactly one DMARC
  result, that the sender's domain passed DMARC (a DKIM signature alone is not enough).
  The newest `Authentication-Results` line must name your mail server (the account's
  incoming mail server), and it must be the only line that does: a line added by any
  other server, a second line naming your server, two DMARC results, a failed DMARC
  check, a message with more than one sender address or anything WeMailIt cannot read
  strictly means the offer is not shown. So a message that only pretends to come from
  your bank, or comes from a look-alike address, cannot be trusted this way.
- **Only on Mailcow accounts.** The check above is only as good as the receiving mail
  server: it must add its own line to every message and put it on top. WeMailIt knows a
  Mailcow server does, so it offers Always Load only for accounts set up for Mailcow:
  in the desktop app, an account added with Detect Settings (the Mailcow layout, without
  typing the servers yourself); on a WeMailIt server, accounts on a Mail Server the
  administrator set up as Mailcow. On any other account it is never offered, because a
  sender could write a line that looks like your server's own.
- **Only for mail that came in.** Messages in Sent and Drafts never came through your
  receiving server's check (they were saved by a mail program, which could also put any
  line in them), so it is not offered there either.
- **The exact address.** The button shows the address that will be trusted; it is taken
  from the message, never typed, and compared ignoring capital letters, as elsewhere in
  WeMailIt. Another address of the same company is not included.
- **Never in Junk.** In the Junk folder it is never offered and never applied.
- **Yours only.** The list is kept for you and the account the message is in (with your
  mail on the WeMailIt server, or on your computer in the desktop app). Settings → Mail
  → **Always Load Images From** lists the senders, each with **Remove**; removing one
  only stops the automatic loading.

### Pictures Sent Inside A Message

Pictures that came inside the message (not loaded from the internet) are shown as the
message opens, up to 2 MB each and 5 MB together. Showing them tells nobody that you
read the message. Under the message, **Pictures In This Message** lists them (folded
away when there are more than six), each with its type, size and the sender's
description; press one to open it larger. **Save All…** saves them all: a ZIP file
(`pictures.zip`) on the web, a folder you choose in the desktop app (an existing file is
never replaced; a new name like `logo (2).png` is used instead).

- **Large pictures** (over 2 MB) are held back so messages open quickly: the strip "N
  large pictures sent inside this message are not shown yet" offers **Show Large
  Pictures**, which shows them for this message, up to 15 MB each and 40 MB together.
- **Pictures that cannot be shown** are said in a strip and in the list: types WeMailIt
  never shows (SVG and others), pictures that cannot be read, and ones too large (over
  15 MB, over 40 megapixels, or more than one message shows together: a picture used
  several times in the text counts each time, and one message shows at most 100
  megapixels in all). **Save Picture** still saves the file as it came, without opening
  it. In the message itself such a picture is a dashed box with the sender's description;
  the box does not yet say why the picture is not shown.
- **Only pictures the message places in its text are listed.** An attachment that merely
  carries an id for that (some mail programs give one to every attachment) stays under
  Attachments.
- **If the list cannot be had** (for example after opening many messages quickly), a line
  says so with **Try Again**; in Junk, **Show Pictures Sent Inside** is still offered.
- **In Junk**, the pictures sent inside are hidden too, because junk mail often uses them
  to look like a bank or a shop: **Show Pictures Sent Inside** shows them for that
  message. Remote images are never loaded in Junk.
- **The viewer** opens over the reading pane (the whole screen on a phone): the picture
  never larger than it is, the sender's description, **Save Picture…**, **Copy Picture**
  where the browser allows it, and small pictures to move between them. Left and Right
  move (on a phone, swipe), Escape closes it and returns to the picture you opened. A
  picture that could not be fetched (for example while two downloads are running)
  offers **Try Again**.
- Only PNG, JPEG, GIF and WebP are ever shown, decided by the picture's own bytes, not
  by what the message says it is. The page shows a picture from a private copy of its
  bytes made in the page (a `data:` address rather than the `blob:` one the mockup
  named), never from the message.
- **Always Load From** lists each sender under **Settings → Mail → Always Load Images
  From**; with several accounts, each row says which account it is for. In the desktop
  app, when Save All stops part-way, the message says how many pictures are already in
  the folder.

## Your Mail in the Desktop App

Once the desktop app has an account, the mail window works as described above for the
web client, with your computer doing the server's part. The differences:

- **Formatted (HTML) messages** are cleaned on your computer, in the same way and with
  the same limits as on the server, and shown in the same locked-down box. Remote
  images are blocked until you press Load Images, as above; your computer fetches them
  itself, so the sender sees your internet address. When many messages are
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
  message as read. Previews are not available yet.
- **Save All…** appears next to the attachments when a message has two or more. It asks
  once for a folder (Windows' own folder dialog, "Choose A Folder For 5 Attachments",
  starting in **Downloads**), then saves each attachment into that folder as its own
  file:
  - **Nothing is ever replaced.** If a file of that name is already in the folder, the
    attachment is saved as `name (2)`, `name (3)`… and the list says so ("Saved as
    Q4 Planning (2).pdf: Q4 Planning.pdf was already there."). Two attachments with the
    same name get the same treatment ("two attachments are named photo.jpg").
  - Each file is saved the same way as one attachment: written to a `.wemailit-…part`
    file first and renamed only when complete, marked as coming from the internet, and
    never opened or run. The names and the folder are decided by the app, never by the
    page.
  - While it saves, a bar and the list show how far it is: "Saving 2 of 5 to
    Downloads…" when two are saved and the third is being written (the bar says "2 of 5
    saved"). A screen reader hears that line at most every few seconds, and the result
    at the end. **Stop** finishes the file being written and saves no more; what is
    saved stays, no half-written file is left, and **Save The Other 3** saves the rest
    into the same folder. After the result, focus goes to its first button (or back to
    Save All when there is none).
  - **One file failing does not stop the others** (for example one that cannot be read
    from the message, that takes too long, or whose name the folder does not take, such
    as when every `name (2)` … `name (100)` is taken). The result lists each file
    ("Saved", "Not saved: …"). **Try Again For The Other 2** saves only those, into the
    same folder, without asking again; **Choose Another Folder…** asks for a new folder
    for them, and the result then says that the files saved before are still in the
    earlier folder.
  - A name too long to take ` (2)` is shortened first, so the numbered name keeps its
    number and extension.
  - Each message keeps its own Try Again (for the 20 messages saved most recently), so
    saving another message's attachments does not take it away. Leaving the message
    while it saves and coming back shows the run, or how it ended, with its Try Again.
    Locking the app (which is also what signing out of or blocking a linked app does)
    forgets what waits for Try Again and stops a running Save All before its next file.
  - **A folder that cannot be written to stops at once** (full, read only, or no longer
    there): "Nothing was saved" (or how many were), with **Choose Another Folder…**.
  - Pressing Cancel in the folder dialog saves nothing and is not an error.
  - **Limits**: one Save All counts as one save towards the 60 a minute and holds one of
    the two at once; each file can be at most **40 MB** and a message at most **100**
    attachments (above that Save All is greyed and says so). There is no total limit,
    since files are written one at a time. There is no warning for program files (as for
    one attachment) and no Show In Folder button yet.

## Writing and Sending

In the web client, **New Message** (top of the side column) opens the composer in the reading pane.
**Reply**, **Reply All** and **Forward** (reading pane toolbar), or clicking into the
quick reply box, open it below the conversation; switch between the three at the top
of the composer. What happens when a message is sent, and the limits, are described in
[Sending Mail](sending.md).

- **From**: choose which of your mailboxes sends the message. It is always sent from
  that mailbox's own address. The list has the mailboxes the window shows: after a
  Mail Account sign-in, only those at the mail server that checked your password (see
  [Signing In](signing-in.md#when-the-mail-server-changes)).
- **To, Cc, Bcc**: type addresses and end each with a comma, semicolon, Enter or Tab;
  each becomes a chip. Suggestions come from your contacts (people you wrote to
  lately first), then **Recently Written To**: addresses a message of yours was
  actually sent to, at most 500 (the list shows five contacts and three recent
  addresses). Arrow keys move through them, Enter or Tab adds one (pressed before the
  suggestions have come, it waits for them), Escape closes the list, and
  **Shift+Delete** forgets a Recently Written To address (contacts are not changed);
  **Settings → Mail → Forget Recent Addresses** forgets all of them. Without contacts (sample data, single sign-on) the
  suggestions come from people in the mail this window has loaded ("From Your Mail").
  See [Contacts](contacts.md#contacts-in-mail).
  An incomplete address stays as a red chip and blocks sending; select it to edit it.
  **Cc** and **Bcc** add those rows. Reply goes to the sender; Reply All adds everyone
  else on the original except you; Forward starts empty.
- **Subject**: replies get "Re:", forwards "Fwd:", never twice. Sending without a
  subject asks first.
- **Formatted or Plain Text**: Formatted offers bold, italic, underline, bulleted and
  numbered lists, quotes, links and Clear Formatting; a plain-text version is always
  sent along. Plain Text sends text only. Links can only be web (`https://`,
  `http://`) or email (`mailto:`) addresses. Pasted text keeps only these kinds of
  formatting; anything else (colours, fonts, scripts) is removed, and pictures from the
  internet in what you paste are left out, with a note saying how many (WeMailIt never
  fetches them into a message; save them and use Insert Picture).
- **Pictures in the text** (Formatted only, see
  [Pictures In The Text](#pictures-in-the-text) below): **Insert Picture** in the
  formatting bar, pasting a picture, or dragging pictures onto **Put In The Text**.
- **The original** is quoted below a reply or forward as plain text, collapsed; Show
  Quoted Message shows it. A forward also sends the original's attachments: they are
  listed under **Include Attachments From The Original**, all ticked; untick any you
  do not want (see [Sending Mail](sending.md#what-it-does)). A file over the per-file
  limit says **Too Large** next to its size (screen readers read it with the file's
  name) and must be unticked before you can send. The line below the list shows how
  many are ticked and the size of all the message's files together, the original's and
  the ones you attached, against the message limit (the text counts too, see
  **Attachments** below). If a ticked file is no longer in the original, the composer
  names it and asks you to untick it. A message attached to the original is sent as an
  `.eml` file. After a reply or forward
  the original shows a reply or forward symbol in the message list and the reading
  pane. **Send** stays unavailable until the original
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
- **Drafts are saved on the server**, in the Drafts folder of the account in From (see
  [Sending Mail](sending.md#drafts) for when and how). The indicator in the action row
  says **Saving…** (only for a save that takes longer than half a second), **Saving In
  10 Seconds** (the server asked a save you asked for to wait a few seconds), **Saved To
  Drafts** with the time and the folder's name, **Could Not Save** (WeMailIt tries again
  after 30 seconds, then every 2 minutes; Try Again tries now), or **Saved On This
  Device Only** (offline, no Drafts folder yet, or the sample data). Click it for the
  details. **Ctrl+S** saves at once. Until a save is confirmed the message stays in this
  browser tab only, never in the browser's storage. If the account has no Drafts folder,
  the composer asks once: **Create Drafts Folder** or **Choose A Folder** (Inbox, Sent,
  Trash, Junk, Archive and the server's All and Flagged views cannot be chosen; a plain
  folder, or one with a mark WeMailIt does not know such as `\Important`, can). If the
  draft was changed on another device, both copies are kept and the composer says
  **This Draft Changed On Another Device**, with **Keep Both** (the main button: both stay
  in Drafts), **Keep My Copy**, **Use The Other Copy** (it opens in this composer) and
  **Compare Copies**. Compare Copies shows This Copy and The Other Copy side by side (on a
  phone, one above the other in a sheet): To, Cc, the files and the first lines that
  differ, with what only one copy has marked. Keep Both says "Both Copies Are In
  Drafts." Keep My Copy and Use The Other Copy save your latest changes first; while one
  runs, the buttons are greyed and the focus stays on the one pressed. The copy you do
  not keep goes to Trash, and the note after it has **Undo** when the mail server names
  where in Trash it went (otherwise it says it can be moved back from Trash); the note
  stays while the pointer or the focus is on it. If a copy was saved again while you
  were choosing, nothing is moved and the comparison shows both copies again as they are
  now, with the focus on its title. If the saved copy was removed elsewhere, the text is
  saved as a new draft and the composer says so.
- **Files a saved draft no longer has** (the file or its copy was deleted elsewhere)
  stay listed, marked **Not In Drafts Any More**, with a note naming them: attach them again or
  remove them. The draft is not saved or sent until then.
- **Closing** (× or Esc) a message with changes not yet in Drafts asks **Save Draft**
  (the main button), **Discard Draft** or **Keep Writing**. A message already saved, or
  an empty one, closes at once. Offline, the question says so: Save Draft keeps the
  draft in this window and saves it to Drafts when you are back online, while the page
  stays open. If Save Draft does not work, the question says why and offers **Try
  Again**, **Discard Draft** or **Keep Writing**. **Discard** of a saved draft moves it
  to Trash ("Draft Moved To Trash." with Undo for 10 seconds; it can still be moved back
  from Trash after that); a draft never saved on the server says "Draft Discarded."
  with Undo.
- **Closing the window or signing out** first saves every open draft with changes, and
  asks only when that does not work (**Close Anyway** or **Sign Out Anyway**, or Keep
  Writing).
- **The Drafts folder** lists each saved draft as its own row, by who it is to ("No
  Recipients Yet" when there is nobody), with a red **Draft** tag; a draft already sent
  is tagged **Sent · Kept Here** (the copy in Sent could not be saved, so the draft is
  your copy; choosing it shows **Save To Sent**, which puts it in Sent and then removes
  it from Drafts, or says why it could not, with **Try Again**; only a limited number of
  sent messages per account are kept for Save To Sent), **Sent · Removing** (it leaves
  Drafts at the next sync) or **Sent · Now In Sent** (Save To Sent put it in Sent, but
  the draft changed elsewhere, so it stays until you discard it, which moves it to
  Trash; no Save To Sent). A folder you chose as Drafts works the same way, and the
  indicator's details show its own name. Choosing a draft shows it in the reading pane with
  **Edit Draft**; double-click or Enter opens it in the composer, with its From,
  recipients, subject, text, files and the line saying what it replies to or forwards,
  with **Open Original** to read the original. A draft already open says **This Draft
  Is Already Open**, and **Go To It** brings its composer forward. On a phone, tapping a
  draft opens it in the composer straight away, or says why it could not.
- **Pop Out** (the arrow button at the top right, or Shift+Ctrl+O) shows the message in
  a larger window on top of the mail window; the same button or shortcut brings it back.

### Pictures In The Text

A formatted message can show pictures in its text, sent inside the message (not loaded
from the internet).

- **Ways in.** **Insert Picture** (the picture button in the formatting bar) opens a
  menu: **From This Computer…** (a file picker) and **Paste Picture** (the picture on
  the clipboard; where the browser does not allow that, the menu says to press Ctrl+V in
  the text). You can also paste a picture (a screenshot, for example) or drag pictures
  onto the message. While files are dragged over a formatted message, two targets
  appear: **Drop To Put In The Text** (the picture goes where you drop it) and **Drop To
  Attach** (any file, as it is). While a picture is being prepared, a "Preparing The
  Picture…" box holds its place in the text. In Plain Text, dragged and pasted files are
  attached.
- **Pasted content.** Pictures inside pasted content that are already in the message
  (cut and pasted within the composer) and pictures carried in the pasted content itself
  are kept. Only pictures that would be loaded from the internet are left out, and a
  note says how many.
- **Types.** Only PNG, JPEG, GIF and WebP go in the text, decided by the file's own
  bytes, not its name. Moving (animated) WebP pictures are not put in the text. Any other
  file (HEIC, TIFF, SVG, a PDF) is attached as a file instead, and a note says so.
- **Limits.** Up to 10 MB per picture and 50 pictures per message; pictures count in the
  message's 25 MB like attachments do. A picture over 10 MB, or past the 50th, is not
  attached by itself: a note offers **Attach As File** and says that its location and
  camera details stay in it. A picture whose header says more than 16,384 pixels a side
  or 100 million pixels (or whose size cannot be read) is not put in the text, with the
  reason. The size line under the message counts the pictures in the text. When the
  message is over its limit and pictures could be smaller, the composer offers **Make
  All Pictures Smaller**; it keeps whatever you write meanwhile.
- **Large photos.** A photo over 2 MB or 2560 pixels a side asks **This Photo Is Large**:
  **Make It Smaller** (at most 2048 pixels a side, done in your browser or the app before
  it goes in the text), **Keep Original Size** or **Cancel**. **Do Not Ask Again**
  remembers the answer on this device; **Settings → Mail → Pictures In Messages You
  Write** changes it back. GIF pictures are never made smaller (they could lose their
  animation). Make It Smaller is the only time WeMailIt changes the picture itself: JPEG
  and WebP are saved again at high quality, PNG without loss, turned the way the photo
  was taken. When a photo would only be attached (every one over 10 MB at its original
  size), the question says that its details stay and shows no location tick.
- **Location and camera details** (Exif, XMP and similar: where and with what a photo
  was taken) are removed from every picture in the text when the draft is saved or the
  message is sent, unless you untick **Remove Location And Camera Details** in the large
  photo question or in Settings → Mail. A picture whose details cannot be removed safely
  is neither saved nor sent: the composer says so, and you can attach it as a file
  instead. Removing details never changes the picture itself. Attachments are never
  changed, so before a picture of the text becomes an attachment (Attach As File
  Instead, Switch To Plain Text, over 10 MB or past 50 pictures) the composer says that
  its details are not removed.
- **The picture bar.** Click a picture, or reach it with the arrow keys from the line
  next to it (or choose it in the **N pictures in the text** list under the formatting
  bar), to show its bar: **Small**, **Medium**, **Large** and **Original** sizes (a
  picture is never wider than the text, and never made larger than it is; there are no
  drag handles), **Description…**, **Attach As File Instead** and **Remove Picture**. The
  arrow keys move between the bar's buttons. Under the bar a line says what is read out
  for the picture, and whether its details are kept. Delete or Backspace removes the
  chosen picture, and so does Backspace at the start of the line after a picture or
  Delete at the end of the line before it; **Undo** in the note, or Ctrl+Z, puts it back.
  Escape lets it go, and typing goes on after it.
- **Lists and quotes.** A picture is always a line of its own. A picture put inside a
  quote stays in the quote; a picture put inside a list ends the list there, and the
  list goes on after the picture.
- **Description.** Optional. It starts from the file name without its extension when
  that is words ("beach_at-dusk.jpg" becomes "Beach at dusk"; "IMG_2041.jpg" gives
  none). People who listen to their mail hear it, and it shows when pictures are not
  loaded.
- **Switching to Plain Text** with pictures in the text asks first: the pictures become
  attachments, and their descriptions stay in the text as "[Picture: description]".
- **Forwarding** a message whose text shows pictures lists them under **Include
  Attachments From The Original** as files, each marked **Picture Shown In The Text**;
  pictures under 50 KB (logos, signatures) start unticked.
- **Drafts.** A picture is uploaded once, with the next save; later saves and the send
  take it from the saved draft. A draft opened from Drafts shows its pictures again.
  While one of its pictures is still loading, or could not be loaded, the draft is not
  saved or sent and Switch To Plain Text waits: the composer says which picture, and
  offers **Try Again**. Nothing is saved without it, so it is never lost.

**While and after sending.** The composer shows "Sending To … Recipients…" and cannot
be edited meanwhile. Then:

| You see                   | Meaning                                                                                                                                                                                                                                                                                                                                              |
| ------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Message Sent / Reply Sent | The mail server accepted it for every recipient. The note says whether the copy is in Sent.                                                                                                                                                                                                                                                          |
| Sent To 2 Of 4 Recipients | Some recipients were refused; the card lists each recipient with the server's reason. Nothing more is sent automatically.                                                                                                                                                                                                                            |
| Not Sent: …               | Nothing was sent (every recipient refused, sign-in refused, the mail server cannot be reached, too large, too many messages in a short time, server busy, or no password is saved for the mailbox because the mail server refused it or the administrator changed the mail server). Your message stays in the composer; fix it and press Send again. |
| May Have Been Sent        | The connection dropped after the message was handed over, so WeMailIt cannot tell. There is no Send button then: look in Sent, or ask a recipient, before writing it again.                                                                                                                                                                          |

## Changing Mail

The reading pane's toolbar changes the open conversation, or every chosen conversation
when you have chosen several (see
[Choosing Several Conversations](#choosing-several-conversations)):

| Control                                             | What it does                                                                                                                                                                                                                                          |
| --------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Archive** (E)                                     | Moves the conversation to its account's Archive folder. If the account has no Archive folder, it says "This account has no Archive folder." and nothing changes. Inside Archive it says "These messages are already in Archive." and nothing is sent. |
| **Delete** (Delete key)                             | Moves the conversation to its account's Trash folder. Nothing is ever deleted permanently: in Trash, Delete says "These messages are already in Trash. WeMailIt does not delete mail permanently."                                                    |
| **Junk** (Ctrl+Alt+J)                               | Moves the conversation to its account's Junk folder. Where the mail server allows it, the messages are also marked as junk so its spam filter learns.                                                                                                 |
| **Not Junk** (Ctrl+Alt+J)                           | Shown instead of Junk inside a Junk folder: moves the conversation back to its account's Inbox.                                                                                                                                                       |
| **Move To** (V)                                     | Opens a list of the account's folders under the button (see [Move To](#move-to)).                                                                                                                                                                     |
| **Mark Unread** (Shift+U) / **Mark Read** (Shift+I) | One button beside Flag; its icon and name say what it will do (an unread conversation shows Mark Read). A conversation you mark unread stays unread while it is open.                                                                                 |
| **Flag**                                            | Flags the conversation, or removes the flag (**Remove Flag**). The button shows whether it is flagged.                                                                                                                                                |
| **Tag** (T)                                         | Opens your tag list under the button, to put tags on the conversation or take them off (see [Tags](#tags)). Web client with a WeMailIt server, and the desktop app.                                                                                   |

- **Only this folder.** A conversation stands for its messages in the folder you are
  looking at: archiving a conversation from the Inbox leaves your reply in Sent where it
  is. In **All Inboxes**, **Flagged** and search results, it is the folder the
  conversation is listed from. When the chosen conversations come from several folders,
  WeMailIt changes two folders at a time and the others wait their turn, so the mail
  server does not turn part of your change away as busy. (Changes made at the same
  moment in another tab or the desktop app still count towards the server's limit.)
- **At once, and taken back if refused.** The change shows immediately: an archived,
  deleted, junked or moved conversation leaves the list, the next one opens and the
  keyboard focus moves to it in the list. If the mail server refuses the change (for
  example a read-only folder) or cannot be reached, the conversation comes back as it
  was and the reason is shown under the toolbar, for example "Cannot move this
  conversation to Trash: The mail server cannot be reached right now." or "Cannot move
  these 3 conversations to Projects: …". Close the message with its **Dismiss** button.
  If you opened another conversation or folder (or searched, filtered or sorted) while
  the change was under way, only the rows come back; what you opened stays open.
- **Already there.** A move to the folder the conversations are already in (Archive
  inside Archive, Move To the current folder) is not sent: conversations already there
  are left out, and if that is all of them it says so, for example "These messages are
  already in Archive."
- **Marking read.** Opening a conversation does not mark it read at once. When you keep
  a conversation you opened for about a second, its messages in that folder are marked
  read on the mail server. Passing over it quickly (with the arrow keys and Enter, or by
  clicking on to the next one) leaves it unread. The conversation the list opens for you
  when it loads, the one that opens after a move, and one you marked unread are not
  marked read until you choose them (click them, or press Enter on them). If marking
  read fails, the conversation simply shows as unread again, without a message.
- **Folder counts** are loaded again after each change.
- **Which conversations the keys change.** E, Delete, Ctrl+Alt+J, Shift+U, Shift+I and V
  act on the chosen conversations; with none chosen, on the open one, wherever the
  keyboard focus is in the list or the reading pane. Moving the focus to another row
  does not change which conversation they act on: open it with Enter first. The
  conversation shown only because the list opened it for you when it loaded is not
  changed by a key press (use the toolbar button); the one that opens after a move is.
  Anywhere else (the folder list, the list's filter buttons, the page outside both
  panes) the keys do nothing.
- The keys do nothing while you type in a text field (the search box, the Move To
  filter), while the composer is open, while the right-click menu or the Move To list is
  open, or while a dialog is open.
- **At most 1,000 messages in one change.** If the chosen conversations hold more, it
  says, for example, "Choose fewer conversations: one change can cover at most 1,000
  messages, and these have 1,240." and nothing is sent. The number is the server's
  limit (`maxActionMessages`).
- **More** (the reading pane's toolbar) holds **Create Rule From This Message…** for
  server mail: a short dialog, filled in from the newest message from someone else, saves
  a rule that moves such mail to a folder (see
  [Filters](filters.md#create-rule-from-this-message)). It is also the last item of a
  conversation's right-click menu, greyed (**Works On One Message**) with several
  conversations chosen. With sample data More is not available yet.
- **Not available yet:** **Open in New Window**, and Reply,
  Reply All and Forward on several conversations at once. See [Mail Sync](mail-sync.md#changing-mail) for how
  changes are made on the mail server.

### Undo

Every change you make by hand can be taken back: Archive, Delete, Junk, Not Junk, Move
To, Mark Read, Mark Unread, Flag, Remove Flag and tag changes, for one conversation or several
(design/mockups/mail-actions-more.html).

- **The note.** While a move is under way a note at the bottom of the reading pane says
  "Moving 3 Conversations To Archive…". Once the mail server has answered it says what
  happened, where to ("3 Conversations Moved To Archive.", "1 Conversation Moved To
  Projects / Harbor Migration.", "3 Conversations Marked Unread."), never "deleted", and
  has **Undo**. After Junk it adds that the spam filter is told, where the mail server
  allows that. The note stays 10 seconds, longer while the pointer or the keyboard focus
  is on it, and **Dismiss** (×) closes it and gives the focus back to where it was. Only
  the last change can be undone: a new change replaces the note. Leaving the folder,
  searching or a sync does not remove it. The note never takes the focus by itself.
- **Z** or **Ctrl+Z** undoes while the note (or the strip's Undo, below) shows, from
  anywhere in the window except a text field (where Ctrl+Z keeps undoing typing), and not
  while the composer, a menu, Move To or a dialog is open.
- **Undo of a move** moves the messages back from where they went to the folder each came
  from, by the ids the mail server reported for them there. Undo of Delete takes them
  out of Trash; nothing is ever deleted permanently. Undo of Junk takes them out of Junk,
  and the mail server is then told they are not junk (the same as Not Junk). If the mail
  server did not say where the messages went, there is no Undo: the note says "Undo is
  not possible: the mail server did not say where they went. Open Archive to move them
  back." with **Open Archive**.
- **Undo of Mark Read, Mark Unread, Flag and Remove Flag** puts each message back as it
  was on the mail server just before the change, so a conversation that was half read is
  half read again, and a flag set in another mail program meanwhile stays. A message
  whose earlier state the server did not report is left alone, and if that is all of
  them (or none changed at all) the note has no Undo.
- **After Undo** the rows come back in their places, are chosen again if you had chosen
  several, and the first of them gets the keyboard focus (while Undo is under way, the
  focus stays on the note); the open conversation stays as it is and nothing is marked
  read, also when Undo makes it unread again. This happens only in the list Undo was
  pressed in: in another folder, or if they do not come back in that list, nothing is
  chosen. The note says "3 Conversations Moved Back To Inbox."
  (or "… Put Back As They Were.") for 4 seconds, without Undo: there is no Undo of an
  Undo.
- **If Undo fails** the note says why and where the mail is, for example "Cannot move
  these 3 conversations back to Inbox: The mail server cannot be reached right now. They
  are in Archive." with **Open Archive**. If only some went back, the red strip says, for
  example, "2 of 5 messages could not be moved back to Inbox. They are still in
  Projects. The list shows them as they are now."
- **When not everything changed** (see below), Undo is in the red strip instead of a
  second note: **Undo The 5 That Moved** moves back only what moved; copies left in both
  folders stay where they are. A change the mail server refused as a whole changed
  nothing, so it has no Undo.
- Marking read by opening a conversation (the one-second rule) gets no note: Mark Unread
  undoes it.

### Choosing Several Conversations

- **Choosing.** Point at a row: its avatar turns into a checkbox. Click the checkbox, or
  Ctrl+click the row, to add or remove it; Shift+click chooses every row from the one
  clicked last. With the keyboard: **X** on the focused row, **Shift+Up** or
  **Shift+Down** to choose every row from the one clicked last to the next or previous
  row (moving back towards it makes the choice smaller again), **Ctrl+A** for every
  listed row. Once two or more
  are chosen, every row shows its checkbox (in Compact density too).
- **The list header** then shows how many are chosen ("3 Selected"), **Select All 14**
  and **Clear**; the box at its left chooses or unchooses every listed row. **Clear**,
  **Escape** in the list or a plain click on a row ends the choice; Clear and Escape go
  back to the conversation clicked last. Choosing another folder, searching, or changing
  the filter or the sort also ends it, so rows the list no longer shows are never
  changed by the next action.
- **The reading pane** shows "3 Conversations Selected" with how many messages they
  hold, their folder and account, the first five (and "And 2 More"), and a **Clear
  Selection** button. The toolbar above it and the right-click menu change all of them.
  Reply, Reply All and Forward are greyed: they work on one conversation.
- **After a move** of the chosen conversations, the choice ends and the conversation
  below the last one moved opens. **Undo** brings them back chosen again (see
  [Undo](#undo)).

### Move To

**Move To** (or **V**) opens a list of the folders of the conversation's account under
the button, with a filter box.

- **Recent Folders** come first: the last three folders you moved to with Move To in
  this account, newest first, each with its path. They show only while the filter is
  empty; Archive, Trash, Junk and the Inbox are left out (they have their own buttons),
  and so is the current folder. They are kept in this browser (or the desktop app) only,
  as folder ids, never names; a folder that no longer exists drops out, an account that
  is removed or unlinked takes its recent folders with it, and signing out forgets them
  all. If the browser blocks site storage there are no recent folders and nothing else
  changes.
- **All Folders** follows the folder pane's order, each folder inside another indented
  one step deeper (up to four steps). A folder that only holds other folders (one that
  cannot hold mail) is shown greyed with **Cannot Hold Mail** and cannot be chosen.
- **The filter** matches any part of a folder's whole path, so "vendor" finds Vendor
  Contracts and every folder inside it; a path can be typed with "/" too
  ("projects/vendor"). Matches show their path ("Projects / Vendor Contracts / 2026"), so
  two folders with the same name can be told apart. Sent, Drafts, Archive, Junk and Trash
  always stay at the top level, also on mail servers that keep every folder inside the
  Inbox.

Screen readers hear each folder with its path ("Cutover Weekend, in Projects, Harbor
Migration") and the two groups by name. **Up** and **Down** go through Recent Folders
and All Folders as one list, skipping greyed folders; **Enter** moves, **Escape** closes it
and the keyboard focus goes to the toolbar's **Move To** button (also when you opened
it with **V**); opened from the right-click menu, the focus goes back to the row. A
click elsewhere closes it too. It also closes when its conversations leave the list
(for example moved by another action). The folder the conversations are in shows
**Current Folder** and cannot be chosen; Junk shows **Same As Junk**, Trash **Same As
Delete**, and inside Junk the Inbox shows **Same As Not Junk**. If nothing matches it
says "No folder matches "…". Check the spelling, or clear the filter."

Messages can only be moved to a folder of their own account, so Move To is greyed when
the chosen conversations come from two accounts; pointing at it (or focusing it) says
"Choose conversations from one account to move them to a folder."

### Tags

Tags mark mail across folders, for example everything about one project
(design/mockups/tags.html). They work in the web client with a WeMailIt server and in
the desktop app. You have one list of up to 20 tags for all your mail accounts.

- **The desktop app's list.** The desktop app keeps its tag list (names and colours) on
  your computer. It is not copied to or from a WeMailIt server, even when the app is
  linked to one. Both read the tags on the mail itself, so a tag made in the web client
  shows in the desktop app under **Found In Your Mail** in Settings → Tags, where **Add To
  My Tags** puts it on the desktop list too (and the other way round).

- **Where tags are kept.** A tag is stored on the messages themselves, as a keyword on
  the mail server, so Thunderbird, SOGo and other mail programs can see it. Each tag's
  keyword is made from its name when you create it ("Board Minutes" becomes
  `board_minutes`) and never changes, so renaming a tag or changing its colour only
  changes your list, not the mail. The keyword is shown in Settings → Tags.
- **Putting tags on mail.** **Tag** in the reading pane's toolbar, **Tag…** in the
  right-click menu, or **T** opens the tag list for the chosen conversations, or the
  open one. A tick means a tag is on all of them, a dash on some of them. Click a tag
  (or press **Enter**) to put it on or take it off and close the list; **Space** or
  **1** to **9** do the same and keep the list open, while the field is empty. On a phone
  the list is a sheet that stays open until **Done**. Typing finds a tag; if none has
  that name, **Create Tag "…"** makes it and puts it on at once. Like Flag, a tag
  changes the conversation's messages in the folder you are looking at.
- **Folders that keep no new tags.** Some mail servers limit the keywords one folder can
  hold. A tag the folder does not accept is greyed with **Not Accepted Here**. WeMailIt
  knows this only after it has once changed tags in that folder since the WeMailIt
  server (or the desktop app) last started; before that, the mail server's refusal shows in the red strip and
  nothing changes.
- **Read-only folders.** In a folder the mail server opens read-only, **Tag** is greyed
  with "This folder is read-only, so tags cannot be changed here." as its tooltip, and
  the same words show in a grey strip under the toolbar. The list does not open: **T**
  does nothing, **Tag…** is greyed in the right-click menu, in **More** and in the
  phone's sheet, and the tags under the subject show without × and **Add Tag**.
  WeMailIt knows a folder is read-only after a sync of it, or after the mail server
  refused a change there, since the WeMailIt server (or the desktop app) last started;
  before that, a change is refused before anything changes and the red strip says
  why, and Tag is greyed from then on. When the chosen conversations are in several
  folders and only some are read-only, Tag still opens: the read-only folders' part is
  refused with the same words, and the rest changes.
- **Seeing tags.** A conversation in the list shows up to two tags, then "+2" for the
  rest (one on a phone); a long tag name is cut short with "…". The reading pane shows
  all of them under the subject: × takes one off, **Add Tag** opens the list. The folder
  pane's **Tags** section lists your tags; choose one to see every conversation with it,
  in every folder except Junk and Trash, each row saying which folder it is in. **Tag**
  above the list shows only the conversations with one tag; × on it clears the filter.
  If the rows the tag list was opened for leave the list (the filter hides them, or a
  sync moves them), the tag list closes and the focus goes back.
- **Two quick changes.** Putting a tag on and taking it straight off again reach the
  mail server in that order.
- **Undo.** The note says, for example, "Finance Added To 3 Conversations." with
  **Undo**, which puts each message back as it was.
- **Settings → Tags** (also **Manage Tags…** in the folder pane and the tag list): create
  a tag (a name of up to 40 characters in any language, and one of six colours), rename
  it, change its colour, or remove it from your list. **Found In Your Mail** lists
  keywords other mail programs put on your messages; **Add To My Tags** makes one a tag,
  without changing the mail. With no tags yet, **Add The Five Common Tags** adds
  Important, Work, Personal, To Do and Later, the ones Thunderbird and SOGo already know.
  A name that is already one of your tags is refused: "You already have a tag called
  Finance (upper and lower case do not count)."
- **Removing a tag** asks first. **Keep It On The Mail** (chosen first) only takes the
  tag off your list: the messages keep it, so other mail programs still show it. **Also
  Take It Off N Conversations** takes it off the messages too, in every folder except
  Trash (Junk included, and counted in N), folder by folder; no mail is moved or
  deleted. If some messages cannot be changed, the tag stays in your list and the note
  says how many still have it. Both have **Undo** on the note for a short while; Undo
  puts the tag back only on the messages it was taken off. Leaving Settings stops a
  take-off between batches.
- **Recently Removed.** A removed tag can be restored for 30 days with **Restore**. After
  30 days it is deleted from your list for good. Your mail is never changed by this: the
  messages keep the tag's keyword, and it can show again under **Found In Your Mail**.
  If you restore a tag you also took off the mail, and this browser tab (or the desktop
  app's window) still has the list of those messages, the note offers **Put It Back On N Messages**.
- **Limits.** Up to 20 tags in your list, and up to 200 tags made in the last 30 days,
  counting the removed ones (they stop counting once deleted).

### The Right-Click Menu

Right-click a row (or press the **Menu** key or **Shift+F10** on the focused row) for
the same actions: Reply, Reply All, Forward; Mark Read or Mark Unread, Flag or Remove
Flag; Archive, Delete, Junk or Not Junk, Move To…, and Tag… (web client). Right-clicking a row that is not
chosen changes only that row and does not open it; an outline shows which row it is.
Right-clicking a chosen row changes every chosen conversation ("3 Conversations" at the
top; screen readers hear it in the menu's name, "Conversation Actions, 3
Conversations"). **Up** and **Down** move, **Enter** chooses, **Escape** or **Tab**
closes it and the focus goes back to the row, also when none of its actions can be
used. A click elsewhere closes it too. It also closes when its row leaves the list.
Actions that cannot be used there are greyed.

### When Not Everything Changed

Nothing is said when every message changed. Otherwise there is one sentence per kind of
outcome, counted in messages (messages that were already gone from the mail server are
not counted):

| What happened                                                                                | What it says (example)                                                                                                                                                                                                                                       |
| -------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Some could not be moved                                                                      | "1 of 2 messages could not be moved to Archive. The list shows them as they are now."                                                                                                                                                                        |
| Copied but not removed                                                                       | "2 of 7 messages were copied to Projects but could not be removed from Inbox, so they are in both folders now. The list shows them as they are now."                                                                                                         |
| Copied, still marked deleted                                                                 | "1 of 7 messages is now in both Inbox and Projects, and the one in Inbox is still marked deleted on the mail server, so another mail program could remove it from Inbox. The copy in Projects stays. The list shows them as they are now."                   |
| Connection lost during the move                                                              | "The connection to the mail server was lost while 1 of 2 messages were being moved to Trash: they may still be here. The next sync shows where they are."                                                                                                    |
| Several of these                                                                             | "Not all of the 7 messages were moved to Projects:" with one line per kind ("3 were moved.", "2 are in both folders: …", "1 is in both folders and still marked deleted in Inbox. …", "1 may still be here: …"), then "The list shows them as they are now." |
| Copies left in several folders (several conversations from a search, All Inboxes or Flagged) | Each sentence names the folders that kind came from, for example "3 of 4 messages were copied to Archive but could not be removed from INBOX, Projects and Work, so each of them is in two folders now. The list shows them as they are now."                |
| Some could not be marked                                                                     | "1 of 3 messages could not be marked unread. The list shows them as they are now."                                                                                                                                                                           |

After any of these the list is loaded again to show the messages as they are now. The
same sentences appear in the web client and in the desktop app.

In the desktop app's sample data, every action changes the sample mailbox in memory
only, until the app is closed; the personal sample account has no Archive folder, and
the Junk folders start empty.

## The Sender's Card

Click the sender's name in an open message. The card shows the name and the address
together, with **New Message** (to that address, when you have an account to send
from), **Open Contact** (when the address is in your contacts; it switches to the
Contacts window and opens that contact there) and **Copy Address**. When the sender's
name is not to be trusted (see below), the card's title is the address, not that name.
A name saved in an address book shared with you is marked **From A Shared Address
Book**: someone who shares the book chose it. Escape, a click outside or tabbing out
closes the card. Adding a sender to your contacts is planned.

### Saved Names And Look-Alike Senders

The message list names each sender:

- **In your contacts**: the name you saved, whatever name the message gives. The open
  message adds "Calls themselves “…” in this message" when the two differ.
- **Not in your contacts**: the name the message gives, unless that name
  - matches the name of one of your contacts (upper and lower case, spaces and accents
    are ignored, so "mira OKAFOR" matches "Mira Okafor"),
  - looks like a different email address ("support@example.com" sent from another
    address), or
  - mixes letters of different alphabets in one word (a Cyrillic "а" in a Latin name).

  Then the list shows the **real address** with a warning mark, and the open message
  says why in a warning under its header; when the name is one of your contacts', the
  warning has **Open …** to open that contact. The open message always shows the name
  and the address together, also on a collapsed message of a conversation: a display
  name never hides the address. Characters that show nothing (zero-width and
  direction marks) are removed from names before they are shown, and a right-to-left
  name cannot move the address beside it.

The check asks the server about the senders shown (one request for a list page or a
conversation), as a read that does not count as you being active. If it fails, it is
asked again about half a minute later; until then only the last two checks apply. The
last two checks also work without contacts.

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
client), download attachments one at a time or with Save All (web client) or save them where you choose (desktop app), archive, delete (move to Trash),
junk, move, mark read or unread, flag and tag conversations (one or several at once, from the
toolbar, the right-click menu or the keyboard), load a message's remote images (and always
load them from a sender your mail server confirmed), see, open and save the pictures sent
inside a message, use suggestions from your contacts and Recently Written To, open the sender's card, see saved names and look-alike warnings in the list, collapse the contact sidebar, and change the theme and density. With the desktop app's sample data you can also browse tags;
its attachments cannot be downloaded.

Everything else is visible but **not available yet**: More Filters (advanced search),
More Actions (with sample data), Open in New Window, previewing attachments (and Save All with sample data), contact actions, and
reviewing quarantined messages. With the desktop app's sample data New Message, Reply, Reply All, Forward and the quick reply
box are not available yet, and neither is the account button; in the web client the
account button opens a menu with your name, email address and **Sign Out** (see [Signing In](signing-in.md)). These controls are marked
as unavailable for assistive technology and show "Not Available Yet" when you point at
them or move the keyboard focus to them. Pressing them does nothing.

## On A Phone Or In A Narrow Window

The web client fits the window it is in, and changes as you resize it or turn a phone:

| Window width                       | Layout                                                                                                                                                                                                                                                                                                                                                       |
| ---------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| 1100 pixels and wider              | Everything above: module rail, folder pane, list, reading pane, contact sidebar and status bar.                                                                                                                                                                                                                                                              |
| 720 to 1099 pixels                 | The list and the reading pane. **Folders** (the three lines at the top left) opens a drawer with the modules, your folders, Theme, Density, your account and the status bar's details. In the reading pane, **More** holds Contact Details, Tag and Open In New Window, Junk and Flag when they do not fit, and Create Rule From This Message (server mail). |
| Narrower than 720 pixels (a phone) | One screen at a time.                                                                                                                                                                                                                                                                                                                                        |

On a phone:

- **The list** has its own bar: Folders, **Search** and **Sync**. Under it stand the folder
  and how many are unread in large type (and the account, for one account's folder), then
  a line with the counts and the sync status; tap it when it reports a
  problem. Pull the list down to sync. The round **New Message** button is at the bottom
  right. Nothing opens by itself: tap a conversation to read it.
- **Reading**: the conversation fills the screen, the newest message open. The top bar
  has Back, Archive, Delete, Mark Read or Unread and **More** (Flag, Move To, Junk,
  Contact Details, Tag, and Create Rule From This Message for server mail). Reply, Reply All and Forward are at the bottom. Formatted mail
  uses the full width and is never taller than the screen; wide mail scrolls sideways.
  After Archive, Delete, Junk or Move To you are back in the list. The note with
  **Undo** then sits across the bottom of the list, and New Message moves up above it
  while it shows; on a phone it stays 10 seconds (a touch does not keep it), and its time
  starts again when the screen comes back from the background. The phone's Back does not
  undo. The **Move To** sheet has Recent Folders first, then every folder at its depth,
  as on the desktop.
- **Choosing several conversations**: press and hold a conversation, or tap its avatar.
  Tap more conversations to add or remove them. The bar at the top then shows how many
  are chosen, with Archive, Delete, Mark Read or Unread and More; X ends choosing.
- **Writing**: New Message and Reply open full screen. **Back** leaves the message and
  keeps it in this tab, as on the desktop; open New Message (or the same Reply) again to
  carry on. Attach, More (Formatted or Plain Text, Discard) and Send are in the top bar.
  The formatting buttons show above the keyboard while you write the message text.
- **Search** opens its own screen with the keyboard. The keyboard's Search key searches
  at once; Back ends the search.
- Menus and questions (Move To, More, Discard This Message?, and Compare Copies' Which
  Copy Do You Want To Keep?, which fills the screen) come up from the bottom of the
  screen. Close them with Back, Escape, a tap above them or a swipe down on the
  handle. They stay open when the keyboard opens. Turning the phone on its side (most
  phones are wider than 720 pixels then) closes menus and More; a question about the
  message you are writing is asked again in the new layout.
- The phone's **Back** goes back one step: it closes a menu, a question, the drawer or
  First Time Setup's list of steps, leaves the conversation, ends choosing or search, or
  leaves the message you are writing. Reloading the page always shows the list.
- A greyed control explains itself when you tap it (for example "Not Available Yet"),
  for a few seconds, and a screen reader reads the explanation out.

With a touch screen every button is at least 44 pixels, whatever the window's width;
with a mouse a narrow window keeps the desktop sizes. First Time Setup on a phone shows
one line ("Step 2 Of 5 · …") with a **Steps** button for the list of steps.

## Theme and Density

- **Theme**: the sun, moon or screen button in the top bar opens a menu with **Follow
  System**, **Light** and **Dark**. Follow System (the default) matches your operating
  system's light or dark setting and changes with it. The side column is dark in both.
- **Density**: **Comfortable** shows avatars and a preview line for each conversation.
  **Compact** fits more on screen: two-line rows without avatars or previews, and tighter
  spacing everywhere.

WeMailIt remembers both choices on this computer and browser. If the browser blocks site
storage (for example in a private window), the choice applies until you close the window.

## Keyboard Shortcuts

| Keys                                     | Action                                                                                                                                                                              |
| ---------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Tab, Shift+Tab                           | Move between areas and controls. The focused control always shows a cyan outline.                                                                                                   |
| Down Arrow or J                          | Move to the next conversation in the list                                                                                                                                           |
| Up Arrow or K                            | Move to the previous conversation                                                                                                                                                   |
| Home, End                                | Move to the first or last conversation                                                                                                                                              |
| Enter or Space                           | Open the focused conversation in the reading pane                                                                                                                                   |
| E                                        | Archive the chosen conversations; with none chosen, the open one (not while typing)                                                                                                 |
| Delete                                   | Move the chosen conversations to Trash; with none chosen, the open one (not while typing)                                                                                           |
| Ctrl+Alt+J                               | Junk; Not Junk inside a Junk folder                                                                                                                                                 |
| V                                        | Move To (opens the folder list)                                                                                                                                                     |
| Shift+U, Shift+I                         | Mark unread, mark read                                                                                                                                                              |
| X                                        | Choose or unchoose the focused conversation (Space still opens it)                                                                                                                  |
| Shift+Up, Shift+Down                     | Choose from the conversation clicked last to the previous or next one (back towards it makes the choice smaller)                                                                    |
| Ctrl+A                                   | Choose every listed conversation                                                                                                                                                    |
| Escape in the list                       | End the choice (back to the conversation clicked last)                                                                                                                              |
| Ctrl+Click, Shift+Click                  | Add or remove one row; choose a range of rows                                                                                                                                       |
| Menu, Shift+F10                          | Open the right-click menu for the focused conversation; Up and Down move, Enter chooses, Escape closes                                                                              |
| Up, Down, Enter, Escape in Move To       | Choose a folder (Recent Folders, then All Folders; greyed ones are skipped), move there, close the list                                                                             |
| T                                        | Open the tag list for the chosen conversations, or the open one (not while typing; web client)                                                                                      |
| 1 to 9 in the tag list                   | Put the first nine tags on or take them off, while the field is empty; the list stays open                                                                                          |
| Up, Down, Enter in the tag list          | Move through the tags; Enter puts the highlighted one on or takes it off and closes, or creates the typed tag                                                                       |
| Space in the tag list                    | Put the highlighted tag on or take it off and keep the list open, while the field is empty                                                                                          |
| Escape in the tag list                   | Close it; the focus goes back to the Tag button or the row                                                                                                                          |
| Z, Ctrl+Z                                | Undo the last change (also a tag change) while its note (or the red strip's Undo) shows; not in a text field                                                                        |
| Ctrl+1 to Ctrl+5                         | Switch to Mail, Calendar, Contacts, Tasks or Notes                                                                                                                                  |
| F9                                       | Send And Receive: check every mailbox for new mail now                                                                                                                              |
| Ctrl+K                                   | Go to the search box; in the composer's message text, Insert Link                                                                                                                   |
| Enter in the search box                  | Search now, without waiting                                                                                                                                                         |
| Ctrl+Enter                               | Send (in the composer)                                                                                                                                                              |
| Escape                                   | In the search box, end the search and go back to the folder; close the theme menu; in the composer, close a menu or suggestions, then close the message (asks first if it has text) |
| Shift+Ctrl+O                             | Pop the composer out, or bring it back                                                                                                                                              |
| Ctrl+B, Ctrl+I, Ctrl+U, Ctrl+Space       | Bold, italic, underline, clear formatting (Formatted messages)                                                                                                                      |
| Ctrl+Shift+8, Ctrl+Shift+7, Ctrl+Shift+9 | Bulleted list, numbered list, quote (Formatted messages)                                                                                                                            |
| Up/Down Arrow in the theme menu          | Choose a theme option; Enter selects it                                                                                                                                             |

In a web browser some Ctrl shortcuts (such as Ctrl+1) may switch browser tabs instead;
they work in the desktop app.

The mail letter keys (J, K, E, V, X, Shift+U, Shift+I, Ctrl+A, Ctrl+Alt+J) go by the
key's place on the keyboard, the place of that letter on an English (US) keyboard, so
they also work with a Cyrillic, Greek or other layout. A character typed with AltGr is
never taken for Ctrl+Alt+J.

The message list is a single Tab stop: Tab moves into it at the open (or last focused)
conversation, and the arrow keys move within it. Moving the focus does not open a
conversation; Enter does.
