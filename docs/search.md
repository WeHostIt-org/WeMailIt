# Searching Your Mail

WeMailIt searches the copy of your mail it keeps: on the WeMailIt server for the web
client, on your computer for the desktop app. That copy is updated at every sync, so a
search is as fresh as the last sync, and the results say so.

## The Search Box

Type in the search box at the top (Ctrl+K or / goes there). The search runs when you
pause typing, or at once when you press Enter. Escape first closes the suggestions, then
ends the search and brings the folder back.

At the box's right end, the **scope button** chooses where to search:

- **This Folder**: the folder you had open.
- **This Account**: every folder of that folder's account.
- **All Accounts** (the default).

The choice lasts until the search ends. Alt+Down opens it from the box.

**Junk and Trash** are left out unless you search inside one of them, tick Include Junk
And Trash under More Filters, or press Search Junk And Trash Too under No Results.

## Suggestions

When the box is empty, it shows your **recent searches** (the last 8). They are kept on
this device only, never on the server. Each can be removed with its × (or Delete on the
highlighted one), Clear Recent Searches removes all of them, and they are all forgotten
when you sign out. Settings → Mail → Search → Keep Recent Searches turns them off (which
forgets those kept).

While you type, up to 4 **people** rows from the conversations already on screen are
suggested: **From** for anyone, and **Sent To** as well for people you wrote to (seen in a
Sent folder). Choosing one adds that filter. Nothing you type is sent anywhere for these
suggestions. **Search Contacts** and **Search Events** run the same words in Contacts or
Calendar.

## Filters

While a search runs, a row of chips under the results heading shows its filters: Date,
Attachment, Unread, Flagged, Tag, and one chip per filter set (From, Sent To, Subject,
Folder). Each chip's × removes it, and the results change at once. The filters apply to
every match, not only to the first 100. A search of filters alone, with no words, is
allowed.

**More Filters** (the funnel button, or Ctrl+Shift+F) opens a panel under the search box
that sets several at once: Words, From, Sent To (To or Cc), Subject Has, Date (Any Time,
Last 7 Days, Last 30 Days, Last 12 Months, or Between two days, by the message's date in
your time zone), Tag, Search In, Folder, Has Attachment, Unread, Flagged, and Include Junk
And Trash. Search fills the chips and closes it; Escape or Cancel closes it unchanged.

**Typed shortcuts** are a quicker way to fill the same filters. Type one and a space (or
Enter) and it becomes a chip:

| Type | Finds |
| --- | --- |
| `from:priya` | From a sender whose name or address holds "priya" |
| `to:sam` | Sent to someone (To or Cc) whose name or address holds "sam" |
| `subject:budget` | The subject holds "budget" |
| `tag:urgent` | Has the tag Urgent |
| `in:archive` | In the folder Archive |
| `after:2026-01-31` | On or after 31 January 2026 |
| `before:2026-03-01` | Before 1 March 2026 |
| `has:attachment` | Has an attachment |
| `is:unread` | Unread |
| `is:flagged` | Flagged |

Anything else stays plain words: OR, NOT, quotes and wildcards are searched as text. A
shortcut that names no tag or folder you have stays words too. The ? button beside More
Filters lists the shortcuts and keys.

## Results

Results are conversations, newest first (Sort switches to oldest first). Each row shows
where it is: the folder, the account when you have more than one, "+1 folder" when the
conversation spans more, and "2 of 5 match" when not every message matches. The searched
words are marked in bold.

The newest 100 are shown first; **Show 100 More** adds the next 100, up to 1,000. Past
that the heading says so: add words or filters to find older mail.

Opening a result keeps the list. The reading pane shows **Result 1 Of 12** with Previous
and Next (Ctrl+, and Ctrl+.).

**Save Search** (the pin button in the chips row) keeps the words, filters and scope
under **Saved Searches** in the folder pane, never the results: it runs again each time
you choose it. You can keep up to 20. Removing one (its ×) keeps it so Undo can put it
back; a removed saved search is never deleted, and no mail is touched.

## What Is Searched

Subjects, people (names and addresses in From, To and Cc), attachment file names, the
start of each message, and the whole text of messages you have opened. Not searched: the
rest of messages never opened, and what is inside attachments (never indexed).

Attachment file names are added at sync for new mail. Mail synced before this version
gets them over the next syncs (up to 200 messages per folder each time, read from the mail
server's message outline only), or at once when you open it.

## Notes Under The Heading

- An account whose **first sync is still running** gets a note: "12,400 of about 30,000
  messages listed. Older mail from this account is not found yet." The "about" figure is
  what the mail server reported at the last sync. When that figure is not known yet, the
  note says how many of its folders are not synced yet.
- An account whose mail server **no longer accepts its password** or **cannot be
  reached** gets a note: results may be missing newer mail.
- The line at the end says how fresh the search is: "Searched your synced mail, synced up
  to …". In the desktop app it says the mail stored on this computer; offline, it says
  Offline.

## Search On The Mail Server

At the end of the results, and under No Results, **Search On The Mail Server** asks the
mail server itself, one account after another in the scope. It finds words in the whole
text of messages never opened. It never runs by itself: it costs the mail server real
work and can take up to a minute per account. Stop ends it after the account being
searched.

It cannot search for attachments or tags: with those filters the button is disabled and
says why. Dates there are the day the mail server received a message. Each message found
opens in the reading pane. One that is not downloaded yet is marked On Server: it opens
after a short fetch of that one message (read-only on the mail server), and is then kept
like synced mail. If the folder changed on the mail server since the search, search again
after the next sync. It needs a connection, and at most 20 such searches run in 10
minutes.

## The Desktop App

The desktop app always searches the mail stored on your computer, linked to a WeMailIt
server or not: linking never sends your mail to the WeMailIt server, so a search there
would find nothing of yours. Offline it still searches its copy and says so; Search On The
Mail Server is then disabled.

## On A Phone

The search screen has the same scope button in its bar, a **Filters** button that opens
the Filters sheet (From, Sent To, Date, Tag, Folder, Has Attachment, Unread, Include Junk
And Trash; Clear All and Show Results), and the chips under the heading. Recent searches
and people are suggested under the bar while you type, as in the wide layouts.

## Limits

At most 200 characters and 10 words, 2 searches of yours at once, 120 a minute, and 1,000
results. A search that takes too long asks for more or longer words.
