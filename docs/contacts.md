# Contacts

WeMailIt shows the address books on your Mailcow server (SOGo, CardDAV) and uses them
when you write and read mail. This is **round one, "Read And Complete"**: WeMailIt
reads your address books and never changes them. Contacts work in the web client
(after a WeMailIt or Mail Account sign-in) and in the desktop app. Sample data and
single sign-on sessions have no contacts.

## The Contacts Window

Choose **Contacts** in the module rail (Ctrl+3), or in the menu on a phone.

- **Address books** (left): every address book found for each of your mail
  accounts, with how many contacts it holds. **All Contacts** shows every book at once.
  Books shared with you that you cannot change on the server are marked **Read
  Only**. In round one every book is read-only in WeMailIt. On a phone, and when the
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
  which address book and account it comes from, and why it cannot be changed: **Read
  Only** for a book shared with you, **Read Only In This Version** for your own.
- **Fields WeMailIt cannot show** (from other apps, or special labels) are counted on
  the card with a few examples: "2 more fields that WeMailIt cannot show (for example a
  social profile and related people). They stay unchanged on the server." When there
  are more than three, **Show What They Are** lists their names.
- Leaving the Contacts window for Mail or Calendar and coming back keeps the address
  book, the search, the open contact and where the list was scrolled.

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
address books says so quietly under its name in the address books. The window says
plainly when:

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
| **Contacts Need Your Mail Account** | This sign-in (single sign-on, or the administrator recovery sign-in) cannot open mail, so it has no contacts. |

### On A Phone

The list fills the screen; tapping a contact opens the card as a page with **Back**
(the phone's Back works too). The card's name gets the focus; Back returns to the
contact in the list, where you left it. In a phone's browser, tapping a phone number
offers **Call**, **Send Text Message** and **Copy Number** (Call and Send Text Message
only for plain numbers), and tapping a postal address offers **Copy Address** and
**Open In Maps**, which names where the address goes (Apple Maps, or your maps app on
Android). The desktop app offers only Copy. The address books are in the drawer
(**Address Books**).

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
that mail account. Contact details are not written to logs. Everything on a card is
shown as plain text.

## Not Supported Yet

- Adding, editing or deleting contacts, and **Add To Contacts** from a message
  (round two).
- Merging duplicate contacts.
- Contact lists (groups): lists on the server are left out of the window, the
  suggestions and the counts; the All / People / Lists filter comes with them (round
  three).
- The **Everyone At …** directory of your mail domain.
- Importing and exporting vCard files.
- Photos in the list rows (the list shows initials; the card shows the photo).
- Photos stored at a web address (only photos inside the card are shown), and photos
  over 1 MiB or 16 million pixels.
- Contacts with sample data and for single sign-on sessions.
- Call and New Event in the contact sidebar of the mail window.
- Calendars here (they have a window of their own: see [Calendar](calendar.md)).

Nothing here has met a real Mailcow (SOGo) server yet: discovery and sync were tested
against a fake server shaped like SOGo.
