# Contacts

WeMailIt shows the address books on your Mailcow server (SOGo, CardDAV) and uses them
when you write and read mail. You can add, change and delete contacts in the address
books you may change on the server; every change is saved on your mail server, so
SOGo and your other devices see it too. Contacts work in the web client (after a
WeMailIt or Mail Account sign-in) and in the desktop app. Sample data and single
sign-on sessions have no contacts.

## The Contacts Window

Choose **Contacts** in the module rail (Ctrl+3), or in the menu on a phone.

- **Address books** (left): every address book found for each of your mail
  accounts, with how many contacts it holds. **All Contacts** shows every book at once.
  Books shared with you that you cannot change on the server are marked **Read
  Only**; WeMailIt changes nothing in them. On a phone, and when the
  window is narrow, the address books are in the drawer (**Address Books** in the top
  bar), as the mail folders are.
- **The list** (middle): search by the start of any word of a name, company or
  email address. Case and accents are ignored, so "zoe" finds "Zoë". Sort by
  **First Name** or **Last Name** ("Okafor, Mira"). Contacts are grouped under their
  first letter; names that start with a digit or symbol go under **#**. The sort you
  choose is remembered on this device. To choose several contacts, Ctrl+click (Cmd+click
  on a Mac) or click their round box, Shift+click for a range, or press and hold on a
  phone; then write one **New Message** to all of them. With the keyboard: the arrow
  keys, Home and End move (and show each card), Shift+arrows choose a range, Space or X
  chooses one, Ctrl+A chooses all and Escape ends choosing. ArrowDown in the search box
  goes to the list.
- **The card** (right): the photo (or initials), name, company and title, email
  addresses, phone numbers, postal addresses, birthday, websites and notes. Each
  address and number has **Copy**. Each email address has **New Message**, which
  opens the composer with that address in To; **New Message** is there only when you
  have a mail account to send from. Websites open in a new tab (web) or your default
  browser (desktop); only `http` and `https` addresses are links. The card also says
  which address book and account it comes from. When a contact cannot be changed, the
  card says why: the book is shared with you read only, or the card is in an old
  vCard format (2.1) or written in a way WeMailIt cannot change safely. **Copy To My
  Contacts** makes a copy you can change.
- **Fields WeMailIt cannot show** (from other apps, or special labels) are counted on
  the card with a few examples: "2 more fields that WeMailIt cannot show (for example a
  social profile and related people). They stay unchanged on the server." When there
  are more than three, **Show What They Are** lists their names.
- Leaving the Contacts window for Mail or Calendar and coming back keeps the address
  book, the search, the open contact and where the list was scrolled.

### Adding And Changing Contacts

- **New Contact** (in the list's toolbar) opens an empty card in the chosen address
  book: name, company and title, email addresses, phone numbers, postal addresses,
  birthday (the year is optional), website and notes. A contact needs a name, a
  company or an email address. **Edit** on a card opens the same form with what the
  card holds.
- **Notes** can be up to 10,000 characters. A longer note written by another app is
  shown but locked: WeMailIt never shortens it; change it where it was written. The
  same goes for a name, company or title longer than 1,000 characters. A company
  with departments from another app (`Acme;Sales`) can be renamed but not cleared
  here, so the departments are not lost.
- Mistakes are shown next to the field (an email address without `@`, the 31st of
  April, a website that is not a web address); nothing is saved until they are fixed.
- **Only what you change is written.** Fields WeMailIt cannot show (a social profile,
  related people, a photo, labels from other apps) stay on the server exactly as they
  were. A label you choose replaces only that line's label; the number or address on
  that line stays exactly as written. If a card has the same number twice, removing
  one removes one line. A very large card (more than 2,000 lines, or more than 200
  of one kind such as phone numbers) is shown but cannot be edited here.
- **Changed on the server meanwhile.** If the contact was changed elsewhere (in SOGo,
  on your phone) after you opened it, WeMailIt saves nothing and shows **This Contact
  Changed On The Server**, with your change and what is on the server now, field by
  field. **Apply My Changes To The New Version** saves your changes onto the newer
  version (yours win where both changed the same field; the other changes are kept;
  something you removed that was changed on the server meanwhile stays);
  **Discard My Changes** keeps the server's version. Nothing is written over without
  you seeing it.
- **Add To Contacts** from a message: click the sender's name, then **Add To
  Contacts**. The name and address are filled in; choose the address book (**Save
  In**) and save, or **Edit More Details…** to open the full form.
- **Copy To My Contacts** on a card from a shared or read-only book saves a copy in
  one of your own books. The original is not changed.
- **Which address book comes first.** New Contact (outside a chosen book), Add To
  Contacts and Copy To My Contacts start with your account's own address book: the
  one SOGo makes for every user (its "Personal Address Book", whatever its name in
  your language). WeMailIt knows it by its address on the mail server, never by its
  name. Add To Contacts uses the account the message came to. When the mail server
  does not show which book is yours, or yours is read-only, the first book you can
  change is chosen. You can always pick another under **Save In**.
- **Unsaved changes.** While a contact has changes you have not saved, leaving it asks
  **Discard Your Changes?** (**Keep Editing** or **Discard Changes**): opening another
  contact, Settings, signing out, and closing the window. In the browser, closing the
  tab or reloading shows the browser's own question instead. Switching to Mail or
  Calendar keeps your changes without asking.

### Deleting And Recently Deleted

- **Delete** on a card (or the Delete key in the list, also for several chosen
  contacts, at most 100 at a time) asks first, then deletes the contact on your mail
  server. The note at the bottom says what was deleted and offers **Undo**.
- WeMailIt keeps a copy of every contact it deletes for 30 days under **Recently
  Deleted** (in the address books on the left). **Restore** puts one back in its
  address book. A contact deleted elsewhere (in SOGo) is not kept here.
- **No copy, no delete.** The copy is stored before the server is asked. If it cannot
  be stored (Recently Deleted keeps at most 1,000 contacts and 64 MB per account), the
  contact is not deleted and the note says so. If the server does not answer, the
  delete may have happened, so the copy stays under Recently Deleted. Copies older
  than 30 days are removed when contacts sync.
- A contact that was changed on the server after you opened it is not deleted; the
  newer version is shown instead.
- Restore does not write over anything: if a contact is at the same place on the
  server again, or its address book is gone or read only now, the copy stays and the
  note says so.

### Export

**Export As vCard File…** (in a card's menu, the list's menu, or for the chosen
contacts) saves the contacts as one `.vcf` file, exactly as they are stored, byte for
byte. In the web client the browser downloads it; the desktop app asks where to save
it. A whole address book, or at most 500 contacts at once, can be exported, up to 8 MB
of cards; a bigger export is refused (choose fewer contacts). A stored card that is
not UTF-8 text is left out, and the note says how many were. The file is named after
the contact or address book, with characters Windows does not allow in file names
replaced.

### Lists

Contact lists (groups) on your mail server are shown among your contacts, can be
written to, and can be made and changed in WeMailIt (see
[Making And Changing Lists](#making-and-changing-lists)).

- A list's row shows a list mark, a **List** tag and how many members it has.
  **Show** (All / People / Lists, after Sort) picks what the list in the middle shows;
  like the address book and the search, it is kept while WeMailIt is open.
- A list's card shows its **Members**. A member is looked up only in the list's own
  address book: one found there opens their card when chosen (a member without an
  email address is shown, and left out when sending); an address that is not a
  contact is shown as **Not In This Address Book**, still receives, and can be copied.
  A list made in SOGo keeps each member's name and address too: when that member's
  card is gone, the member is shown the same way, by the name and address the list
  kept, and still receives. A `mailto:` member whose address belongs to exactly one
  person of the same address book is shown as that person, with the address the list
  names. Members that cannot be found at all (their card was probably deleted) are
  counted in a note and left out.
- **A list inside a list.** A member that is itself a list (or a list naming itself)
  is not opened: a note says how many members are lists that cannot be opened here,
  and they are left out when sending. Write to that list on its own instead.
- **Lists over 1,000 members.** WeMailIt reads the first 1,000 members of a list; a
  note says how many more were not read, and those are not shown and are left out
  when sending. People and lists chosen after such a list are still used.
- **New Message To List** writes to every member with an email address. The note at
  the bottom (and screen readers) says how many recipients were added and what was left
  out, and why. New Message To List is shown but off when no member has an email
  address (the reason is read out with the button).
- Lists can be chosen together with people: **New Message To All** turns lists into
  their members, and **Delete** deletes the chosen lists too (their members stay). At
  most 500 contacts and lists can be chosen for one new message; with more, WeMailIt
  says so and asks nothing of the server. Export saves a list's card as it is, not
  member by member.
- In To, Cc and Bcc, a **Lists** group comes after Contacts (at most two lists, each
  with how many members it has); choosing one adds its members as separate recipients.
  Another list can be chosen while the first is still being looked up, and anything
  typed, added or removed meanwhile is kept.
- Wherever a list's members are added, each address is added **once across the whole
  message**: an address already in To, Cc or Bcc is not added again, your own address
  is never added from a list, and nothing is added past the message's recipient limit.
  The note says how many were added, and how many were left out for each reason
  (already on the message, your own address, over the recipient limit, without an email
  address, not found, a list inside a list, not read past a list's first 1,000
  members).
- One request adds at most 1,000 addresses and looks at most at 5,000 list members.
  When it stops early, the note says so: the contacts and lists chosen after that
  point were not used. Choose fewer and write a second message for the rest.
- When looking up the members takes too long (the server is busy), nothing is added
  and the note says "Looking up the members took too long because the server is busy.
  Try again in a moment." In To, Cc and Bcc, what you had typed comes back so you can
  choose the list again. Asking for members too often in a short time gets "Too many
  contacts requests. Wait a moment and try again."

WeMailIt reads lists stored as vCards: `KIND:group` with `MEMBER` (vCard 4), and the
`X-ADDRESSBOOKSERVER-KIND` / `X-ADDRESSBOOKSERVER-MEMBER` form of Apple Contacts, as
well as the lists SOGo makes in its own list format. vCard members are `urn:uuid:`
references to a card's `UID` or `mailto:` addresses; SOGo's members refer to a card in
the same address book and carry the name and address the list kept.

### Making And Changing Lists

- **New List** (next to New Contact; on a phone in the list's "…" menu) opens an empty
  list in the card pane: a **List Name**, where to save it when you have more than one
  address book of your own, and its members. **Save List** (or Ctrl+S) saves it on your
  mail server, where SOGo and other apps that sync that address book can read it (not
  every phone app shows lists).
- **Edit List** on a list's card (or Enter on the list's row) opens the same editor.
  Members have a **Remove** button named after them; after a Remove the focus moves to
  the next member. Nothing is changed until **Save List**; **Cancel** asks first when
  there are changes. **Delete List…** is at the bottom.
- **Add A Member** finds people of the list's own address book as you type. Down moves
  into the results, Enter adds, Escape closes them. People already in the list, and
  lists (a list cannot be put inside a list), are shown greyed with why. A whole email
  address nobody in the book has offers **Add … As A New Contact** first (Enter): the
  contact is saved in the list's address book at once, then added; and **Add As An
  Address Only** second, which adds the plain address. `Name <address>` gives the new
  contact its name (the last word as the family name). For **Add As An Address Only**
  only SOGo's own lists keep the typed name; a vCard group keeps the address alone, and
  the choice says that some lists keep only the address. A contact made this way stays
  in the address book even when the list is not saved: its row says **Saved As A
  Contact · Not In The List Yet**, a note under the box says so, and **Discard Your
  Changes?** names it.
- **Members come from the list's own address book**, or are plain addresses. A list
  holds at most **1,000 members**, and one save adds at most **500**; the editor says
  how many to remove when a change goes past either. A list with more than 1,000
  members can only be renamed in WeMailIt: the editor says so and offers no Add or
  Remove. Members WeMailIt does not show (past 1,000, lists inside the list, members not
  found in the book) are named in a note and stay as they are.
- **What is kept.** A change rewrites only the lines it changes: everything else on the
  list's card stays byte for byte, and the list keeps its format. A new list is saved in
  SOGo's own list format in a SOGo address book, and as a vCard 4 group anywhere else
  (also in a SOGo address book whose server does not take SOGo's list format: the list
  is then saved as a vCard 4 group in the same book). Adding someone whose address is in
  the list already writes no second line. WeMailIt never writes over a newer version: when the list changed on the server after
  you opened it, **This List Changed On The Server** says so, nothing is saved, and
  **Apply My Changes To The New Version** puts your additions, removals and name on the
  newer list (or **Discard My Changes**). When saving fails, **The List Was Not Saved**
  says why and your changes stay in the editor.
- **Undo.** After Save List, Add To List or Remove, the note at the bottom offers
  **Undo** for 10 seconds (the time waits while the pointer or the focus is on the
  note). Undo puts the list back as it was, but only when nobody has changed it since;
  otherwise the note says "This list changed since; Undo is no longer possible." When the
  server does not name the version a save made, or the list changed again right after
  the save, no Undo is offered.
- **Add To List…** in a person's "…" menu, or on the bar when several people are
  chosen, shows the lists of their address book with ticks. For one person the lists
  they are in start ticked, and unticking one takes them out of it; for several people
  nothing starts ticked (WeMailIt does not know who is in which list). The button says
  what it does (**Add To 1 List**, **Remove From 1 List**, **Change 2 Lists**), with
  Undo, and the note counts who was added, who was in the list already, and where they
  were removed. **New List With These…** starts a new list with them. People of
  different address books, people in an address book shared with you, or more than 500
  at once cannot be added (the reason is shown).
- **The Lists section** of a person's card names the lists of their address book they
  are in ("In Book Club and Design Team"); each opens with a click, and **Remove** takes
  the person out of that list (with Undo).
- **Deleting a list** (Delete List… in the list's "…" menu or the editor, or the Delete
  key on its row) asks first, names the list and says its members are not deleted. Only
  the list goes; a copy is kept for 30 days under **Recently Deleted** (marked as a
  list), where Restore puts it back with the same members.
- **Lists in an address book shared with you read only** cannot be changed: Edit List
  is off, with the reason read out with it. **Copy List To My Contacts** (in the list's
  "…" menu) makes a list you can change in your Personal Address Book; the members are
  copied as plain addresses; the note says how many were left out (members without an
  address, not found, lists, or past 1,000).
- **Deleting a list WeMailIt cannot change** (too many lines, an old format) is still
  offered in its "…" menu when the address book is yours.
- Making and changing lists needs a connection to your mail server.

### Duplicates And Merging

**Find Duplicates** (in the list's "…" menu, or **Possible Duplicates** in the address
books on the left) shows contacts of one mail account that may be the same person.
Nothing is changed until you merge.

- **How they are found.** Two contacts are grouped when they share an email address
  (ignoring upper and lower case) or the same phone number: these groups are **Likely**.
  Numbers are compared by all their digits (spaces, dashes and brackets do not count).
  The same number written with and without its country code (+44 20 7946 0000 and
  020 7946 0000) is the same number only when the rest of the digits are identical and
  the difference is exactly the country code or the leading 0. Numbers that only end
  the same way are **Possible** ("Similar phone number"), and merging keeps both. Contacts
  that only share their full name (ignoring case, accents and spaces) are **Possible**
  too. A number or address shared by more than 50 contacts (a switchboard) groups
  nobody, and lists are never grouped. Contacts of different mail accounts are never
  grouped; with more than one account, the buttons at the top choose which one.
- **It uses your contacts as last synced**, so it puts no load on your mail server. When
  they were last synced more than a day ago, or you are offline, the page says so.
  WeMailIt compares at most 5,000 contacts of an account (by their names, addresses and
  numbers only, never photos) and says how many were left out. Finding duplicates often
  in a short time gets "Too many requests" (20 times in 5 minutes).
- **Not The Same Person** hides a group for good. WeMailIt remembers it (on the WeMailIt
  server for the web client, on your computer for the desktop app); your contacts on the
  mail server are not changed. **Show Hidden** at the bottom shows those groups again,
  each with **Show As Possible Duplicates**.
- **The card says so too.** A contact that may have a duplicate shows a small "Possible
  duplicate of …" line on its card, with **Merge…**. It names the contacts that share an
  address, a number or the name with this one (not those found only through another
  contact of the group).
- **Merging** opens from a group's **Merge…**, from a card's "…" menu (**Merge With…**),
  or with two to five contacts chosen in the list (**Merge…** on the bar). Two to five
  contacts of address books you can change, in one mail account, are merged at a time.
- **What the merged contact keeps.** Email addresses, phone numbers, postal addresses and
  websites of all of them are kept (the same one once). For the name, nickname, company
  and job title, birthday, notes and photo, choose which contact's to keep; the fuller
  one is chosen to start with, and notes can keep **Both, one after the other**. The photo
  is asked when more than one contact has one, and a chosen photo is written the way the
  kept contact's card needs it, so it shows. The same postal address written with other
  upper and lower case is kept once. Choose
  **Keep This Contact** above a column to keep that contact (its place on the server
  stays). Fields WeMailIt cannot show stay on the kept contact, and the ones the others
  had that it lacks are added as they were written. The **Result** row says what the one
  contact will hold. On a phone, each field that differs is asked one after another.
- **Lists that named a merged-away contact** now name the kept one, with the same email
  address the list used (the kept contact has it, since addresses are joined), so nobody
  drops out of a list. A list in another address book keeps that address as a plain
  address. A member WeMailIt cannot point anywhere stays as it was, and a list that could
  not be changed (it changed meanwhile, or is in a format WeMailIt does not write) is
  reported as not changed, with the reason; Try Again still names it. When a list that
  names members by address already names the kept contact at another address, the
  merged-away contact's address stays in it as a plain address.
- **Nothing is lost.** Before anything is written, a copy of every contact (and every list
  that changes) is kept under **Recently Deleted**. Then the kept contact is saved, the
  lists are changed and the others are deleted, each only if nobody changed it on the
  server meanwhile. If a contact changed after you opened the merge, nothing is merged
  and the dialog shows the new version. If a step does not finish (the contacts service
  did not answer), the dialog lists every step and offers **Try The Last Step Again** and
  **Undo The Merge**; until then you may see both contacts. When the answer to a step was
  lost, WeMailIt first reads what is really on the server before trying again or undoing,
  and never removes a copy under Recently Deleted unless the same contact is on the
  server as it was. Only one of Try Again, Undo and finishing runs for a merge at a time;
  another one started meanwhile (in another tab, say) is told the merge is already in
  progress. A merge that did not finish shows **Try Again** next to **Undo Merge** under
  Recently Deleted.
- **Undo.** The note after a merge offers **Undo** for 10 seconds. Later, for 30 days,
  **Undo Merge** on the kept contact's copy under Recently Deleted does the same, and the
  merged-away contacts there can be restored one by one. Undo puts every contact and
  list back as it was, unless it was changed since: then it is left as it is now, its
  copy stays under Recently Deleted, and the note says so.
- **Known limits.** Recently Deleted keeps at most 1,000 copies (64 MiB) per account;
  when it is full the oldest copies go first, and a merge whose kept contact's copy went
  can no longer be undone or tried again (the contacts on the server are not affected).
  A contacts server that rewrites a card when it saves it (reorders or adds lines) makes
  the merge's own save look changed: Try Again then stops at that step, and Undo leaves
  that contact as it is now and keeps its copy under Recently Deleted.
- **Read-only books and other accounts.** Contacts in a book shared with you read only,
  or in different mail accounts, are not merged ("These Contacts Cannot Be Merged").
  **Copy Details Into …** copies what you choose into your own contact instead; only
  that contact changes.
- Merging needs a connection to your mail server.

### Syncing

Contacts sync **together with your mail**: when mail's background sync runs (see
Settings → Mail), the contacts of the account are synced too. **Sync** in the
Contacts window syncs them now. Opening the window does not sync every time: it
shows the contacts as stored, with "Synced · 10:32" (or "Offline · Contacts From
10:20"), and starts a sync by itself only when an account's contacts were never
synced or not for 15 minutes, one account after another. A sync that background sync
is already running is followed, not started twice. If the window opens while you are
offline, it syncs once the connection is back, but only if you used it lately. When a
sync takes very long, the window stops waiting for it after a few minutes and says so;
**Sync** asks again.

A sync finds your address books on your mail server (only on your account's own mail
server, over HTTPS), then fetches what changed. While it runs, the window shows how far
it is; during the very first sync, contacts show as they arrive. An account without
address books says so quietly under its name in the address books.

When your mail server no longer lists an address book (it was deleted or unshared
there, or it falls past the 200 address books WeMailIt takes from one account), WeMailIt keeps
its copy for 30 days but hides it: its contacts are not shown, searched or offered in
Mail, and nothing can be saved or moved into it. If the book is listed again within
those 30 days, it comes back with its contacts and is then synced afresh from the
server. After 30 days the copy is forgotten. A sync that fails, or finds no contacts
service, never hides a book.

The window says plainly when:

| What you see | What it means |
|---|---|
| **Finding Your Address Books**, then **Loading Your Contacts** | The first sync is running; nothing is stored yet. |
| **No Address Books Found** | Your mail server answered, but no contacts service was found. **What Was Tried** lists the addresses asked. |
| **The Mail Server Refused The Sign-In For Contacts** | The mail password was not accepted for contacts. In the web client, sign out and sign in again with your current mail password; in the desktop app, change it where you change your mail password. |
| **The Contacts Service Cannot Be Reached** | Your mail server's contacts service did not answer, or its certificate was not valid. |
| **Too Many Contacts To Keep** | An address book, account or your contacts in total are over WeMailIt's storage limit; what fits is kept. |
| **Contacts Could Not Be Synced** | Something else went wrong; **Look Again** tries again. |
| **You Are Offline** | Your device has no connection. Contacts already synced are shown; Sync waits. |
| **The contacts sync … is taking a long time** | WeMailIt stopped waiting for a sync that did not end. The contacts shown are as of the last sync; **Sync** asks again. |
| **Contacts Need Your Mail Account** | This sign-in (single sign-on without a linked mailbox, or the administrator recovery sign-in) cannot open mail, so it has no contacts. |

### On A Phone

The list fills the screen; tapping a contact opens the card as a page with **Back**
(the phone's Back works too). The card's name gets the focus; Back returns to the
contact in the list, where you left it. In a phone's browser, tapping a phone number
offers **Call**, **Send Text Message** and **Copy Number** (Call and Send Text Message
only for plain numbers), and tapping a postal address offers **Copy Address** and
**Open In Maps**, which names where the address goes (Apple Maps, or your maps app on
Android). The desktop app offers only Copy. The address books are in the drawer
(**Address Books**). Edit List and New List fill the screen, with **Cancel** and
**Save** in the top bar; Add To List… opens as a sheet from the bottom.

## Contacts In Mail

- **Suggestions in To, Cc and Bcc.** Type a name or address: suggestions from your
  contacts come first (people you wrote to lately on top), then **Recently Written
  To**: at most five contacts and three recent addresses, each recent one with when you
  last wrote to it ("Last Written 14 Mar"). While you type, the suggestions narrow at
  once and are brought up to date as the answer comes. Use the arrow keys, then Enter
  or Tab to add one, and Escape to close the list; Enter or Tab before the suggestions
  have come waits for them. If suggestions cannot be loaded, the list says so (it does
  not say nothing was found); type the whole address.
  Recently Written To holds only addresses a message was actually sent to (accepted by
  your mail server), at most 500, newest first; addresses that are already contacts
  are not repeated there. **Shift+Delete** on a Recently Written To suggestion forgets
  it. **Settings → Mail → Forget Recent Addresses** forgets all of them, after asking;
  your contacts are not changed. See [The Mail Window](mail-window.md#writing-and-sending).
- **The sender's card.** Click the sender's name in an open message: the card shows
  the name and address together, with **New Message**, **Open Contact** (when the
  address is in your contacts: it opens the Contacts window at that contact) and
  **Copy Address**. A name saved in an address book shared with you is marked **From A
  Shared Address Book**, since someone else chose it. The contact sidebar shows the same
  name, always with the address, and its New Message button writes to them.
- **Saved names and look-alikes.** A sender whose address is in your contacts is shown
  with the name you saved. Anyone else is shown with the name they give, unless that
  name matches one of your contacts, looks like a different email address, or mixes
  letters of different alphabets (a Cyrillic "а" in a Latin name): then the list shows
  the real address with a warning mark, and the open message says why. A display name
  never hides the address. See [The Mail Window](mail-window.md#saved-names-and-look-alike-senders).

## Privacy

Your contacts and your Recently Written To are yours alone. Nobody else on the
WeMailIt server can see them, and a Mail Account sign-in sees only the contacts of
that mail account. Contact details are not written to logs; the server's audit log
records only that a contact or list was added, changed, deleted or merged (and how
many), in which account and address book, never a name or an address. Not The Same
Person is kept by WeMailIt only, never written to your contacts. Everything on a card is
shown as plain text.

## Not Supported Yet

- Finding duplicates by similar names (typing mistakes): only the same name is found.
- Merging more than five contacts at once, or contacts of different mail accounts.
- Adding or changing photos (photos already on a card stay as they are).
- Importing vCard files.
- Moving a list to another address book, and a list inside a list.
- The **Everyone At …** directory of your mail domain.
- Photos in the list rows (the list shows initials; the card shows the photo).
- Photos stored at a web address (only photos inside the card are shown), and photos
  over 1 MiB or 16 million pixels.
- Contacts with sample data and for single sign-on sessions.
- Call and New Event in the contact sidebar of the mail window.
- Calendars here (they have a window of their own: see [Calendar](calendar.md)).

Nothing here has met a real Mailcow (SOGo) server yet: discovery, sync and changes
were tested against a fake server shaped like SOGo.
