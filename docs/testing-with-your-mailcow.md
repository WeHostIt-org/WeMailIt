# Testing WeMailIt With Your Own Mailcow

Nothing in WeMailIt has been tried against a real Mailcow or SOGo yet. Every automated
test uses fake servers on the test machine, and several features rest on guesses about
how SOGo, Dovecot and Mailcow behave. This page is a list of tests to run **by hand**
against your own Mailcow, in the WeMailIt screens, and to send back with your results.

The tests are ordered by importance. Part 1 decides features that are **not built yet**
because they wait for these answers. Part 2 checks decisions that were made on a guess.
Part 3 checks features that are built but have never met a real server.

You do not have to do them all at once. Each test says what it needs, and the
[results table](#results-table) at the end has one row per test. Leave a row empty
when you skip a test, and write **Did Not Run** with a word on why when a step could not
be done (a button missing, an error).

The separate owner test for moving a WeMailIt server to PostgreSQL in Docker
(`pg-compose-owner-test.md`, handed to you with the PostgreSQL work) is not repeated
here.

## Read First: Safety

- **Use test mailboxes only.** Make two new mailboxes on your Mailcow for these tests
  (called A and B below), never a real person's mailbox. Meeting tests send real
  invitations and answers, and a wrong guess about SOGo shows up as an extra mail to
  whoever is invited. Invite only A, B and your own outside address (C, below).
- **Stop after two failures of one kind.** Mailcow blocks an internet address after
  **10 failed sign-ins or refused API calls within 10 minutes** (its netfilter; the
  numbers are Mailcow's defaults, see **System → Configuration → Options → Fail2ban
  parameters** in your Mailcow). The block also stops IMAP and SMTP from that address.
  On the web client every mail sign-in comes from the **WeMailIt server's** address, so
  a block there stops mail for everyone on that WeMailIt server (see
  [Mail Server Brute-Force Protection](install.md#mail-server-brute-force-protection)).
  When a password, a sign-in or an API key is refused **twice**, stop that test, check
  the value, and write down what you saw. Do not try a third time.
- **Nothing in this list deletes anything in Mailcow.** No test deletes a mailbox,
  mail, a contact or a calendar event, or turns anything off in Mailcow. Mail is only
  moved (Archive, Move To, Junk and back), and calendar events are only added, changed
  or moved. Tests that would delete a meeting are left out on purpose (see
  [Not In This List](#not-in-this-list)). When you are done you may tidy up the test
  mailboxes yourself, in SOGo or Mailcow, as you like.
- **Never enter a real person's password** into a test. WeMailIt never shows a
  password back, and nothing in these tests needs you to send one to anyone.
- **Filters and vacation**: use a test mailbox that has **no** filters or vacation
  message set in SOGo. WeMailIt never replaces another program's active filter script
  (it shows it read only), so a SOGo script would only stop those tests.

## What You Need

| What | Used in | How to get it |
|---|---|---|
| Mailbox **A** on your Mailcow, signed in to WeMailIt (web client with Mailbox Login, or the desktop app) | every test | Mailcow's admin page, Mail Setup → Mailboxes |
| Mailbox **B** on the same Mailcow, signed in to SOGo (and, for some tests, to WeMailIt in a second browser or a private window) | meetings, busy times | the same place |
| An **alias** on the same Mailcow that delivers to A only (for example `team-test@your.domain`) | M5 | Mailcow's admin page, Mail Setup → Aliases |
| An **outside address C**, at another mail provider that has a calendar able to send invitations (for example an Outlook.com or Gmail account of your own) | M1 to M5, M12 to M14 | your own account elsewhere |
| A **second calendar** in A's SOGo (for example "WeMailIt Test 2") | M7 | SOGo's Calendar: add a new calendar (the **+** beside the calendar list) |
| SOGo's web page for A and B (Mailcow's webmail) | most tests | `https://<your mailcow>/SOGo/` |
| Optional: Thunderbird, to look at a message's source | M13 | |

**Reading a message's source.** Some tests ask for a line from a mail's headers. In SOGo
open the message, then its menu (the three dots), then **View Message Source** (the
menu wording may differ by SOGo version). In Thunderbird: **View → Message Source**.

**Counting mails.** Several tests ask "how many mails did C get". Look in C's inbox
**and** in C's calendar: some providers (Gmail, Outlook.com) file calendar answers away
by themselves and show them only as a change in the event's guest list. Wait 5 minutes
before counting.

## How To Write Down Results

Each test ends with **Write down**: short fixed choices. Copy them into the
[results table](#results-table) (or just reply with the test id and the choices). When
something looks wrong, a screenshot or the exact wording on screen helps more than a
description. Never send passwords, API keys or app passwords along with the results.

---

## Part 1: Tests That Decide Features Not Built Yet

The meetings mockup (`design/mockups/meetings.html`, approved) says that **D1 Answer One
Day Of A Series** and **D5 Record This Answer** are built only after a real SOGo test.
M1 to M5 are that test. They also check the meeting features already built, which rest
on the same guesses.

### M1: Does SOGo Stay Quiet When WeMailIt Changes One Day Of A Meeting?

**Decides:** the most important guess of all: that SOGo honours `SCHEDULE-AGENT=CLIENT`,
the mark WeMailIt puts on meetings it answers itself, **also on one changed day of a
series**. If SOGo ignores it, SOGo sends its own mail to the organizer whenever
WeMailIt writes such a meeting, so answers arrive twice. Answering one day of a series
(D1) for invitations that came by mail is built only if this holds.

**Needs:** A in WeMailIt, outside address C with its calendar, SOGo for A.

1. In **C's calendar**, make a repeating meeting: every day for 5 days starting
   tomorrow, 10:00 to 10:30, title "M1 Test", and invite **A only**. Send it.
2. In WeMailIt as A, open the invitation mail. The card above the text should show the
   meeting as new, with **Add To**, **Accept**, **Tentative** and **Decline**.
   Write down what the card showed (New, or "already in your calendar").
3. Leave **Send A Reply To** ticked, choose A's calendar under **Add To**, press
   **Accept**.
4. Wait 5 minutes. Count the answers C got (inbox and the meeting's guest list in C's
   calendar).
5. In **SOGo as A**, open the calendar: the five days should be there, with A's answer
   Accepted. In WeMailIt, open one day: the line under **Your Answer** should say that
   **WeMailIt** sends your answer (because it came from a mail).
6. In **C's calendar**, change **only the third day**: move it to 14:00 ("this event
   only"). Send the update.
7. In WeMailIt as A, open the update mail. The card should say **One Day Changed** and
   offer **Update This Day In My Calendar**. Press it. (WeMailIt itself sends nothing
   for this button.)
8. Wait 5 minutes. **Any mail C gets from A after step 7 was sent by SOGo.** Count them.
9. In SOGo as A: is the third day at 14:00, are the other days unchanged at 10:00, and
   is A still shown as Accepted (for the series and for that day)?

**Write down:**
- Step 2 card: **New** / **Already in your calendar** / other (write the words)
- Step 4 answers C got after Accept: **0** / **1** / **2 or more**
- Step 5 SOGo shows the series, accepted: **Yes** / **No**
- Step 7 card offered Update This Day In My Calendar: **Yes** / **No** (if No, write
  the sentence the card showed instead, for example "Your calendar server updates this
  event itself…" or the card showed **Updated** for the whole meeting)
- Step 8 SOGo sent its own mail after Update This Day: **Yes** / **No**
- Step 9 day moved, others kept: **Yes** / **No**; A still Accepted: **Yes** / **No** /
  **Asked again** (SOGo shows "needs action")

**What WeMailIt does with it:**
- **1 answer at step 4 and No mail at step 8**: the guess holds. D1 (answering one day)
  can be built for invitations that came by mail, and Update This Day stays as it is.
- **2 answers at step 4**: SOGo also answers for meetings added from mail. WeMailIt
  would then stop sending its own answer for them, or stop adding them through SOGo; a
  change of the built meetings code, decided with you first.
- **Mail at step 8**: Update This Day makes SOGo answer the organizer again. That
  button would be changed or withdrawn before anything else, and D1 is not built this
  way.
- **Step 9 No**: SOGo refuses or rewrites a changed day written by an attendee; Update
  This Day would be withdrawn (nothing leaks, but your copy goes stale).

### M2: Does SOGo Stay Quiet When WeMailIt Removes One Day, And When It Is Put Back?

**Decides:** the same guess for **Remove This Day From My Calendar…** (if SOGo ignores
the mark, it sends the organizer a decline), that SOGo keeps the left-out day, and that
a day put back from Recently Deleted (your own event, without people) sends nothing.

**Needs:** M1 done up to step 9 (the same "M1 Test" series in A's calendar).

1. In **C's calendar**, cancel **only the fourth day** of "M1 Test" and send the
   cancellation.
2. In WeMailIt as A, open the cancellation mail. The card should say **One Day
   Cancelled** and offer **Remove This Day From My Calendar…**. Press it, and confirm.
   (This writes the series again without that day; it is not a delete, and the day is
   kept as your own event for 30 days under **Recently Deleted Events**.)
3. Wait 5 minutes. Count mails C got from A after step 2.
4. In SOGo as A: is the fourth day gone and the other days still there?
5. In WeMailIt's Calendar, open **Recently Deleted Events**: is the fourth day listed?
   Press **Put Back** for it.
6. Wait 5 minutes. Count mails C got from A after step 5.
7. In SOGo as A: the fourth day is back as an event of A's own, **without** C as
   organizer and without people. Does it show any people?

**Write down:**
- Step 2 offered Remove This Day: **Yes** / **No** (if No, the sentence shown)
- Step 3 SOGo sent its own mail (a decline): **Yes** / **No**
- Step 4 day gone, others kept: **Yes** / **No**
- Step 5 day listed under Recently Deleted Events: **Yes** / **No**
- Step 6 a mail was sent after Put Back: **Yes** / **No**
- Step 7 the day put back shows people: **Yes** / **No**

**What WeMailIt does with it:** No mail at steps 3 and 6 and the day kept as described:
the built feature stands as documented. A decline at step 3: Remove This Day would be
withdrawn until it can be done without SOGo answering. A mail at step 6 or people at
step 7: Put Back of a day would be changed so it can never send.

### M3: Does SOGo Record An Outside Person's Answer To Your Meeting?

**Decides:** **D5 Record This Answer**. When someone outside your Mailcow answers your
meeting, their answer arrives as a mail. WeMailIt's card then says "Your calendar does
not show this answer yet. The calendar server records it; it shows after the next
calendar sync." If SOGo does **not** read such answers from mail, that sentence is
wrong and D5 (a button to record the answer yourself) is needed. This test also checks
that SOGo sends the invitations WeMailIt only saves, also to outside addresses.

**Needs:** A in WeMailIt, B in SOGo, C with its calendar.

1. In WeMailIt as A: Calendar → **New Event**, title "M3 Test", tomorrow 15:00 to
   15:30, in A's calendar. Under **Attendees** add B's address and C's address. The
   button should say **Save And Send Invitations**. Press it.
2. Wait 5 minutes. Count the invitations **B** got (B's inbox, and B's calendar in SOGo)
   and the invitations **C** got.
3. In **C's calendar**, accept the invitation (this mails an answer to A).
4. In **SOGo as B**, accept it too (or in WeMailIt signed in as B: open the meeting,
   **Your Answer** → **Accept**).
5. In WeMailIt as A, open C's answer mail. Note what the card says.
6. Wait 10 minutes, press **Sync** in WeMailIt, open the Calendar.
7. In **SOGo as A**, open "M3 Test" and look at the attendee list: what does it show
   for B and for C?
8. Open C's answer mail again in WeMailIt: does the card still say the calendar does
   not show this answer yet?

**Write down:**
- Step 2 invitations B got: **0** / **1** / **2 or more** (and whether it was put in B's
  calendar in SOGo: **Yes** / **No**)
- Step 2 invitations C got: **0** / **1** / **2 or more**
- Step 7 SOGo shows B's answer: **Accepted** / **No answer**
- Step 7 SOGo shows C's answer: **Accepted** / **No answer**
- Step 8 card still says "does not show this answer yet": **Yes** / **No**

**What WeMailIt does with it:**
- **C shown as Accepted**: SOGo records outside answers from mail. D5 is not needed; the
  card's sentence stays.
- **C shown as No answer**: SOGo does not record them. D5 is needed, and the card's
  sentence will be reworded. Before D5 is built, one more question needs a real test:
  whether writing an attendee's answer into your own meeting makes SOGo send everyone
  an update. That cannot be checked by hand with what is built today; it will be tried
  with you, on test mailboxes, as the first step of building D5.
- **0 invitations to C**: SOGo does not send invitations to outside addresses; WeMailIt
  would have to send them itself. **2 to anyone**: something sends twice; send the two
  mails' sources.
- **B's answer not shown**: SOGo does not record a colleague's answer; this is a deeper
  problem with the built meetings code.

### M4: Can A Colleague Answer One Day Of Your Series In SOGo?

**Decides:** **D1 Answer One Day Of A Series** for meetings organized by someone on your
own Mailcow. For those, SOGo itself sends the answer, so D1 works only if SOGo keeps an
answer for one day and tells the organizer about that day only.

**Needs:** A in WeMailIt, B in SOGo.

1. In WeMailIt as A: **New Event**, title "M4 Test", every day for 3 days from tomorrow,
   11:00 to 11:30, **Attendees**: B. **Save And Send Invitations**.
2. In **SOGo as B**, open the **second day** of "M4 Test". Look for a way to answer this
   day only (for example decline "this occurrence"). If SOGo offers it, decline the
   second day only. If SOGo answers only the whole series, write that down and stop.
3. Wait 5 minutes. In **A's** inbox (WeMailIt or SOGo), what mails came from B?
4. In **SOGo as A**, look at B's answer on the first, second and third day.
5. In WeMailIt as A, open the second day of "M4 Test" and look at the people and
   answers shown, if any.

**Write down:**
- Step 2 SOGo offers answering one day: **Yes** / **No**
- Step 3 mails A got from B: **None** / **One, about the second day** / **One, about the
  whole series** / other
- Step 4 SOGo shows B declined only the second day: **Yes** / **No**
- Step 5 what WeMailIt showed (a sentence is enough)

**What WeMailIt does with it:** **Yes, Yes, one mail about that day**: D1 can be built for
colleagues' meetings too (WeMailIt would write your answer for that one day and let
SOGo send it). Otherwise D1 is built only for invitations that came by mail (if M1
passed), and the card keeps telling you to answer that day in SOGo.

### M5: Invitations To An Alias, Add To My Calendar Only, And Answer As

**Decides:** several guesses about invitations that do not name your own address
(sent to an alias or a list):
- that SOGo keeps the copy made by **Add To My Calendar Only** (its own identifier,
  plus a note line `X-WEMAILIT-ADDED-FROM`), sends nobody anything for it, and refuses
  a second copy under the same name;
- whether SOGo treats an **alias** of the mailbox as "you". WeMailIt does not know a
  mailbox's aliases, so it treats an alias as "not your address". If SOGo treats it as
  you, Put Back of a meeting organized under an alias may invite people again without
  WeMailIt asking first;
- that **Answer As…** sends exactly one answer, from A's own address.

**Needs:** the alias (delivers to A), A in WeMailIt, B in SOGo, C with its calendar.

Part 1, an outside invitation to the alias:

1. In **C's calendar**, invite the **alias** (not A's address) to "M5 Test", tomorrow
   16:00 to 16:30. Send it.
2. In WeMailIt as A, open the mail. The card should say your address is not among the
   people invited and lead with **Add To My Calendar Only**. Press it.
3. Press **Add To My Calendar Only** a second time if it is still offered.
4. Wait 5 minutes. Count mails C got from A.
5. In **SOGo as A**: how many "M5 Test" events are there, and does it show an organizer
   or people?
6. Optional: in SOGo, export A's calendar (the calendar's menu, **Export**), open the
   file in Notepad and search for `X-WEMAILIT-ADDED-FROM`.

Part 2, Answer As in the calendar:

7. In **SOGo as B** (a colleague on your Mailcow), make a meeting "M5b Test" tomorrow
   17:00 to 17:30 and invite the **alias** (not A). Save it.
8. In **SOGo as A** and in WeMailIt's Calendar as A: does "M5b Test" appear in A's
   calendar by itself (SOGo put it there)?
9. If it appears in WeMailIt: open it. **Your Answer** should show **Answer As…** first.
   Choose A's address, then **Accept**.
10. Wait 5 minutes. In **B's** inbox: how many answers came, and from which address
    (A's own address or the alias)?

**Write down:**
- Step 2 card led with Add To My Calendar Only: **Yes** / **No**
- Step 3 second press: **Not offered** / **Refused** / **Made a second copy**
- Step 4 mails C got: **0** / **1 or more**
- Step 5 copies in SOGo: **1** / **2**; organizer or people shown: **Yes** / **No**
- Step 6 `X-WEMAILIT-ADDED-FROM` found: **Yes** / **No** / **Did Not Run**
- Step 8 the alias's invitation appeared in A's calendar by itself: **Yes** / **No**
- Step 10 answers B got: **0** / **1** / **2 or more**; from: **A's address** /
  **the alias** / **both**

**What WeMailIt does with it:** a second copy at step 3, mail at step 4, or people at
step 5: Add To My Calendar Only would be changed before more use. **Yes at step 8**: SOGo
treats the alias as A, so Put Back would also ask for meetings under an alias (needs
knowing the aliases, not built). An answer from **the alias** or two answers at step 10:
Answer As in the calendar would be withdrawn for meetings SOGo answers for.

---

## Part 2: Tests Behind Decisions Made On A Guess

These features are built. Their approved mockups chose a way of working on a guess
about SOGo or Mailcow; if the guess is wrong, the decision goes back to you.

### M6: Busy Times In The Scheduling Assistant

**Decides:** decision C11 of `design/mockups/calendar-next.html`: WeMailIt asks the mail
server for colleagues' busy times the standard CalDAV way (a free/busy question to the
schedule outbox). Whether SOGo answers that way is not known.

**Needs:** A in WeMailIt, B in SOGo. **Nothing is sent** in this test (you do not save).

1. In **SOGo as B**, make an event for tomorrow 13:00 to 14:00 (any title, no people).
2. In WeMailIt as A: **New Event** for tomorrow 13:00 to 13:30, **Attendees**: B. Do
   **not** save.
3. Open the **Scheduling Assistant** page at the top of the editor.
4. Look at B's row. Then add an address on your Mailcow that does not exist
   (`nobody-here@your.domain`) and look at its row.
5. Close the editor without saving (discard the changes when asked).

**Write down:**
- B's row: **Busy 13:00 to 14:00** / **Not known** / the page said **Busy Times Are Not
  Available**
- The made-up address's row: **Not known** / **Free** / other
- B's event title visible anywhere: **Yes** / **No** (it must be No)

**What WeMailIt does with it:** Busy shown: works as built. **Busy Times Are Not
Available** or Not known for B: SOGo answers busy times only some other way (for
example its own `freebusy.ifb` address); the decision goes back to you before anything
changes. A title visible: report at once.

### M7: Moving An Event To Another Calendar

**Decides:** decision C5 of `design/mockups/calendar-next.html`: WeMailIt first asks SOGo
to move the event itself, and copies, compares and removes the original only when SOGo
refuses. A meeting is moved **only** when SOGo moves it itself. Whether SOGo can move
events, and whether moving a meeting makes it send anything, is not known.

**Needs:** A in WeMailIt with A's two calendars, B in SOGo.

1. In WeMailIt as A: **New Event** in A's first calendar, "M7 Test", tomorrow 09:00,
   no people. **Save**.
2. Open it, **Move To Calendar…**, choose the second calendar.
3. Note what WeMailIt says (a note "Moved…", or **Half Done**).
4. In SOGo as A: is "M7 Test" in the second calendar only?
5. Now a meeting: **New Event** in the first calendar, "M7b Test", tomorrow 09:30,
   **Attendees**: B, **Save And Send Invitations**. Wait until B has the invitation.
6. Open "M7b Test", **Move To Calendar…**, choose the second calendar.
7. Note what WeMailIt says. Wait 5 minutes and count new mails B got about "M7b Test".

**Write down:**
- Step 3: **Moved** / **Half Done** (write its title) / an error (write it)
- Step 4 only in the second calendar: **Yes** / **No**
- Step 7 the meeting: **Moved** / **Refused** (write the words)
- Step 7 new mails B got: **0** / **1 or more** (an update or a cancellation)

**What WeMailIt does with it:** event and meeting moved, B got nothing: works as built.
**Meeting refused**: SOGo does not move events itself; plain events still move by copy,
but meetings cannot be moved between calendars; the decision goes back to you. **Mail
to B**: moving a meeting makes SOGo tell people; WeMailIt would warn first or stop
offering it.

### M8: Contact Lists Between SOGo And WeMailIt

**Decides:** decision B1 of `design/mockups/contact-lists-and-merge.html`: WeMailIt reads
and writes lists in SOGo's own list format, guessed from SOGo's documentation.

**Needs:** A in WeMailIt and in SOGo.

1. In **SOGo as A**, Contacts: make two contacts, "Test One" (`one@example.com`) and
   "Test Two" (`two@example.com`), and a list "SOGo Test List" with both as members.
2. In WeMailIt as A: open **Contacts** (press **Sync** if it was open). Find "SOGo Test
   List": it should show a **List** tag and 2 members.
3. Open it: are both members shown with their names and addresses?
4. In WeMailIt: **New List**, **List Name** "WeMailIt Test List", **Add A Member**: Test
   One. **Save List**.
5. In **SOGo as A**, reload Contacts. Is "WeMailIt Test List" there as a list, with Test
   One as its member?
6. In SOGo, add Test Two to "WeMailIt Test List" and save. In WeMailIt, **Sync**: does the
   list now show 2 members?

**Write down:**
- Step 2 SOGo's list shown as a list with 2 members: **Yes** / **No** / **Shown as a
  contact**
- Step 3 names and addresses right: **Yes** / **No**
- Step 5 WeMailIt's list shown in SOGo as a list with its member: **Yes** / **No** /
  **Shown as a contact** / **Missing**
- Step 6 SOGo's change seen in WeMailIt: **Yes** / **No**

**What WeMailIt does with it:** all Yes: lists stay as built. Otherwise the list format
is wrong for real SOGo and decision B1 goes back to you (WeMailIt can fall back to a
vCard 4 group, which SOGo may show differently).

### M9: Account Setup From An Email Address (Autoconfig, SMTP 465)

**Decides:** that Mailcow's `autoconfig.<domain>` answers as guessed, and decision D7 of
`design/mockups/account-setup-from-address.html`: when Mailcow lists both, WeMailIt
uses **SMTP 465 with TLS** rather than 587 with STARTTLS. Whether 465 is reachable from
your network has not been tried.

**Needs:** the desktop app (Settings → Accounts, or a first run), A's address and
password. The web client's **Look Up** exists only in a new server's First Time Setup
(see [Look Up](first-time-setup.md#look-up)); try it only if you set up a fresh test
server anyway.

1. In a browser, open
   `https://autoconfig.<your domain>/mail/config-v1.1.xml?emailaddress=<A's address>`.
   It only reads. Note whether an XML page appears.
2. In the desktop app: **Add Account** (Settings → Accounts), enter A's name, address
   and password, press **Detect Settings**.
3. Note what it shows: **Settings Found** with both server names and where they came
   from, or **No Settings Found**.
4. If found: write down the IMAP and SMTP names, ports and security shown. Tick **I
   Have Checked Both Server Names** (and the second tick if servers outside your domain
   are named), press **Use These Settings**, then **Continue** (it signs in to IMAP,
   then checks SMTP without sending anything).
5. If A is already added in this desktop app, stop after step 3 instead of adding it a
   second time.

**Write down:**
- Step 1 XML page shown: **Yes** / **No** (certificate error, not found: write it)
- Step 3: **Settings Found** / **No Settings Found** / an error (write it)
- Step 4 servers shown: IMAP `host:port security`, SMTP `host:port security`
- Step 4 the account was added (465 works): **Yes** / **No** (write the message)

**What WeMailIt does with it:** found and added: works as built. Found but SMTP 465
refused: D7 goes back to you (prefer 587 for Mailcow, or try 587 when 465 fails).
Nothing found: Detect Settings falls back to the Mailcow layout at `mail.<domain>`;
write down whether that worked instead.

---

## Part 3: Checks Of Built Features

### M10: Undo After Archive And Move To

**Checks:** that Mailcow's Dovecot reports where moved messages went (`COPYUID`), which
WeMailIt needs to offer **Undo** after a move. Without it the note says "Undo is not
possible: the mail server did not say where they went."

**Needs:** A in WeMailIt with three or more test mails in the Inbox (send them from C).

1. Choose one conversation, press **Archive**.
2. Look at the note at the bottom: does it have **Undo**? Press it (or **Z**).
3. Choose two conversations, **Move To**, a folder of your own (make one in SOGo first
   if needed). Then **Undo**.
4. In SOGo as A: are the mails back in the Inbox, once each, and not left in Archive or
   the other folder?

**Write down:**
- Step 2 Undo offered: **Yes** / **No** (if No, the note's words); mail back: **Yes** /
  **No**
- Step 3 Undo offered and worked: **Yes** / **No**
- Step 4 mails back once each: **Yes** / **No** (copies left behind: write where)

**What WeMailIt does with it:** Yes: Undo works as built. No: Undo of moves needs
another way to find the moved mail; reported back before any change.

### M11: Undo Of Mark Read And Flag

**Checks:** that Undo of Mark Read, Mark Unread, Flag and Remove Flag puts each message
back as the mail server had it just before, and keeps a flag set elsewhere meanwhile.

**Needs:** A in WeMailIt and in SOGo, one unread test mail.

1. In **SOGo as A**, flag the unread test mail. Do not open it.
2. Straight away in WeMailIt (before its next sync), choose that mail and press **Mark
   Read**. Then **Undo**.
3. In SOGo, reload: is the mail unread again, and still flagged?

**Write down:**
- Undo offered: **Yes** / **No**
- After Undo, in SOGo: unread **Yes** / **No**; still flagged **Yes** / **No**

**What WeMailIt does with it:** Yes to all: works as built. A lost flag: report it; it
means WeMailIt's reading of the earlier state is wrong for Dovecot.

### M12: Junk, Undo And Spam Learning

**Checks:** that **Junk** moves the mail to Junk and, where the mail server allows it,
marks it as junk, and that **Undo** of Junk moves it back and marks it not junk (the same
as **Not Junk**). Mailcow's spam filter (Rspamd) is understood to learn from moves into
and out of Junk; how it treats Junk followed straight away by Undo is **not known**.

**Needs:** A in WeMailIt, one test mail from C.

1. Choose the mail from C, press **Junk**. The note should say it moved to Junk and that
   the spam filter is told.
2. Press **Undo** within 10 seconds. The mail should be back in the Inbox.
3. In SOGo as A: is it in the Inbox, and not in Junk?
4. Optional, only if you use Mailcow's Rspamd web page: before step 1 and after step 3,
   note the **Learned** number on its status page.
5. Optional: send C's mail again a day later; is it filed as spam?

**Write down:**
- Note after Junk mentioned the spam filter: **Yes** / **No**
- Back in the Inbox after Undo: **Yes** / **No**
- Optional Rspamd Learned count: before `__`, after `__` / **Did Not Run**
- Optional next mail from C filed as spam: **Yes** / **No** / **Did Not Run**

**What WeMailIt does with it:** a next mail from C filed as spam after Undo means the
learning is not undone; WeMailIt would then say so in the note (Undo cannot unteach the
filter) or change how Junk is undone. Decided with you.

### M13: Is A Sender Confirmed By Your Mailcow?

**Checks:** WeMailIt trusts a sender only when the newest `Authentication-Results`
header line was added by your Mailcow, names the account's incoming mail server, and
shows one DMARC pass. That is the guess behind **Always Load From …** (pictures) and
behind the invitation card's warning that WeMailIt cannot confirm who sent a mail. If
Mailcow names itself differently, nobody is ever confirmed: safe, but Always Load is
never offered and every Update or Remove from an invitation asks again.

**Needs:** the **web client** (Always Load is offered only for accounts on a Mail Server
set up as Mailcow; on the desktop only for accounts added through the Mailcow layout,
so the desktop may not show it), a newsletter-like mail with remote pictures from a
large provider that passes DMARC (for example a mail from C at Gmail or Outlook.com with
a linked picture), and SOGo.

1. In WeMailIt as A, open that mail (in the Inbox, not Junk). Is **Always Load From
   <address>** offered next to **Load Images**? Do not press it unless you want to.
2. Show the message source (see [What You Need](#what-you-need)). Find the **first**
   (topmost) line starting `Authentication-Results:`. Write down the word right after
   the colon (the name of the server that checked it), and whether the line contains
   `dmarc=pass`.
3. Compare that name with the IMAP server name A uses in WeMailIt.
4. If M1 or M3 left an invitation mail from C: did its card warn that WeMailIt cannot
   confirm who sent it?

**Write down:**
- Step 1 Always Load offered: **Yes** / **No**
- Step 2 checking server name: `________`; `dmarc=pass` in that line: **Yes** / **No**
- Step 3 same as A's IMAP server name: **Yes** / **No**
- Step 4 invitation card warned about the sender: **Yes** / **No** / **Did Not Run**

**What WeMailIt does with it:** a different name at step 3 means WeMailIt needs to learn
Mailcow's own name for itself (a change, decided with you); until then nothing is
trusted, which is the safe side.

### M14: Vacation Reply

**Checks:** that Mailcow's Sieve service takes WeMailIt's vacation script (with dates),
answers once per sender within the days you choose, and skips mail Mailcow marks as
spam. None of this has run on a real server.

**Needs:** A in WeMailIt (no SOGo filters or vacation on A), C.

1. In WeMailIt as A: **Settings** → **Vacation Reply**. Note whether the date fields are
   on, or the page says **This Mail Server Cannot Check Dates** or **This Mail Server
   Cannot Send Vacation Replies**.
2. Turn the switch on, **First Day** today, **Last Day** tomorrow, a subject and a short
   message, **Reply At Most Once Every** 7 days. **Save**.
3. From C, send A two mails, a minute apart.
4. Count the vacation replies C got.
5. In SOGo as A, open the vacation (out of office) settings: what does SOGo show?
6. In WeMailIt, **Turn Off** in the bar across the mail window.

**Write down:**
- Step 1: **Dates on** / **Cannot Check Dates** / **Cannot Send Vacation Replies** / an
  error (write it)
- Step 2 saved without an error: **Yes** / **No** (write the message)
- Step 4 replies C got: **0** / **1** / **2 or more**
- Step 5 what SOGo showed (a sentence)

**What WeMailIt does with it:** 1 reply and saved: works as built. An error or 0 or 2
replies: the script needs changing for Mailcow's Sieve; send the exact message shown.

### M15: Filters

**Checks:** that Mailcow's Sieve service takes WeMailIt's filter script and runs it.

**Needs:** A in WeMailIt (no SOGo filters on A), C, a folder "Filter Test" in A.

1. **Settings** → **Filters**: **Add Rule**, "from C's address, move to Filter Test",
   save.
2. From C, send A one mail.
3. Is it in "Filter Test" (in WeMailIt and in SOGo)?

**Write down:**
- Rule saved: **Yes** / **No** (the message); mail filed: **Yes** / **No**

**What WeMailIt does with it:** No: the script needs changing for Mailcow's Sieve; send
the message shown.

### M16: Calendar And Contacts Both Ways

**Checks:** the CalDAV and CardDAV basics against real SOGo: finding calendars, reading,
writing, changes made in SOGo showing in WeMailIt.

**Needs:** A in WeMailIt and in SOGo.

1. In WeMailIt: Calendar. If asked, press **Find Calendars**. Are A's calendars listed
   with their names (and colours)?
2. **New Event** "M16 Test", tomorrow 12:00, a reminder 15 minutes before. **Save**. Does
   it show in SOGo at the right time, with the reminder?
3. In SOGo, change its title to "M16 Changed" and save. In WeMailIt, press **Sync** or
   reopen the Calendar: is the new title shown?
4. Contacts: in WeMailIt add a contact "M16 Person" with an email address and a phone
   number. Does it show in SOGo? In SOGo add a second phone number and save; does
   WeMailIt show it after **Sync**?

**Write down:**
- Calendars found: **Yes** / **No**; event in SOGo right: **Yes** / **No**; SOGo's change
  seen: **Yes** / **No**
- Contact both ways: **Yes** / **No**

**What WeMailIt does with it:** any No is a real bug against SOGo; send the message or
what differed.

### M17: Splitting A Series

**Checks:** that SOGo keeps the days changed on their own when WeMailIt ends a series
earlier for **This One And All After It**.

**Needs:** A in WeMailIt and in SOGo. No people.

1. In WeMailIt: **New Event** "M17 Test", every day for 6 days from tomorrow, 08:00, no
   people. **Save**.
2. Open the **second** day, change it, choose **This Event Only**, set its time to
   08:30, **Save**.
3. Open the **fourth** day, change it, choose **This One And All After It**, set the
   title to "M17 Later", **Save**.
4. In SOGo: days 1 to 3 are "M17 Test" (day 2 at 08:30), days 4 to 6 are "M17 Later".

**Write down:**
- As expected in SOGo: **Yes** / **No** (if No, what differs: day 2 lost its own time,
  days missing or doubled)

**What WeMailIt does with it:** No: the split needs changing for SOGo; reported back.

### M18: Importing A Meeting File Invites Nobody

**Checks:** WeMailIt removes the organizer and the people from imported events, so SOGo
must not send anyone an invitation for them.

**Needs:** M3's meeting "M3 Test" in A's calendar, A's second calendar.

1. In SOGo as A, export A's first calendar to a file (the calendar's menu, **Export**;
   the wording may differ by SOGo version). If your SOGo has no export, write **Did Not
   Run**.
2. In WeMailIt: the second calendar's **…** → **Import From File…**, choose that file.
   Untick every event except "M3 Test". Note what the list says about people. Press
   the **Import** button (it names how many events it adds).
3. Wait 5 minutes. Did B or C get any mail about "M3 Test"?
4. In SOGo as A: the imported copy in the second calendar shows no people.

**Write down:**
- Step 2 imported: **Yes** / **No** / **Already In** / an error (write it)
- Step 3 mail to B or C: **Yes** / **No**
- Step 4 copy shows people: **Yes** / **No**

**What WeMailIt does with it:** any mail at step 3, or people at step 4: report at once;
imports would be stopped until fixed. An error at step 2 because the event's identifier
is already used in another calendar is worth writing down too (unsure how SOGo treats
that).

### M19: Drafts And Sent

**Checks:** drafts saved on the mail server as you type, and the copy in Sent.

**Needs:** A in WeMailIt and in SOGo.

1. In WeMailIt: **New Message** to C, type for a minute (it saves as you write), close
   it without sending.
2. In SOGo, Drafts: how many copies of that draft are there?
3. Open the draft in WeMailIt again, send it. In SOGo: the draft is gone from Drafts,
   and there is one copy in Sent.

**Write down:**
- Copies in Drafts: **1** / **2 or more**
- After sending: one in Sent and none in Drafts: **Yes** / **No**

### M20: New Mail Arrives At Once

**Checks:** that Mailcow's Dovecot tells WeMailIt about new Inbox mail at once (IMAP
IDLE), also after the window has been left alone a long time.

1. Leave WeMailIt open on A's Inbox. From C, send A a mail. Note how long until it shows
   without pressing Sync.
2. Leave WeMailIt alone for an hour or more, then send another one.

**Write down:**
- First mail showed within: **a few seconds** / **minutes** (about how many) / **only
  after Sync**
- After an hour: **a few seconds** / **minutes** / **only after Sync**

### M21: Mailcow Control With A Read-Only Key

**Checks:** WeMailIt's reading of Mailcow's API: the key check and what a read-only key
may do. **Read-only only: no change in Mailcow.** Needs the web client as an
administrator.

1. In Mailcow: **System → Configuration → Access → API**, make a **read-only** key, and
   add the WeMailIt server's address under "Allow API access from these IP addresses".
2. In WeMailIt: **Administration → Mail Server → Mailcow**, **Set Up Mailcow Control**, paste the key,
   **Test Connection**.
3. Open **Mailboxes**. Compare A's protocols (IMAP, SMTP, Sieve and the others) and quota
   with Mailcow's own admin page.
4. Only once: change one character of the key and press **Test Connection** again. Note
   the message. Do **not** repeat this (refused keys count towards Mailcow's block).

**Write down:**
- Step 2: **Read-only key recognised** / an error (write it)
- Step 3 protocols and quota match Mailcow: **Yes** / **No** (what differed)
- Step 4 message for a wrong key (the words)

**What WeMailIt does with it:** a mismatch in step 3 or an unclear message in step 4
means WeMailIt reads Mailcow's answers wrongly; fixed from your notes.

### M22: Detect Settings On A New Web Server (Only If You Set One Up)

**Checks:** that a real Mailcow answers the probes of **Detect Settings** in the web
server's First Time Setup (IMAP 993, SMTP 587, Sieve 4190, SOGo at `/SOGo/dav/`). It exists
only before setup is finished, so run it only on a fresh test WeMailIt server.

1. In First Time Setup, step **Mail Server**, **Mailcow**, type your Mailcow host name,
   press **Detect Settings**.

**Write down:**
- Each of IMAP, SMTP, Sieve, CalDAV And CardDAV: **Found** / the reason shown

### M23: Export A Calendar And Import The File Into SOGo

**Checks:** that a file made by **Export As Calendar File…** opens in SOGo (or another
calendar program) with the right times, time zones and repeating events. WeMailIt asks
nothing of Mailcow to make the file; only SOGo's import writes, into a new calendar
you make for the test.

**Needs:** A in WeMailIt and in SOGo. In A's first calendar: one event in a time zone
other than yours (in WeMailIt's editor, choose another zone, for example New York), one
weekly event that repeats at least 4 times with one day moved, and one all-day event.
Use events without other people, so an import can never invite anyone.

1. In WeMailIt: the first calendar's **…** → **Export As Calendar File…**, **All
   Events**, **Export**. Note the file name and the number of events the message gives.
2. Export again with **Only These Dates**, dates that hold only one day of the weekly
   event. Note the number of events.
3. In SOGo as A: make a new calendar "M23 Test". Import the file from step 1 into it
   (the calendar's menu, **Import**; the wording may differ by SOGo version). If your
   SOGo has no import, use another calendar program (Thunderbird, Outlook, Apple
   Calendar) and write which one.
4. In "M23 Test": compare each event with the same event in the first calendar. Is the
   other-zone event at the same time? Does the weekly event have all its days, with the
   moved day where you moved it? Is the all-day event on the same day, all day?
5. Optional, for the second file: open it in another calendar program, or import it
   into a second new calendar. Does the weekly event come whole (all its days)?

**Write down:**
- Step 1 file name and events: the name / the number
- Step 2 events: the number (1 is right: the weekly event, whole)
- Step 3 imported: **Yes** / **No** / an error (write it) / the program used instead
- Step 4 other-zone time right: **Yes** / **No** (what it showed)
- Step 4 weekly event all days, moved day right: **Yes** / **No**
- Step 4 all-day event right: **Yes** / **No**
- Step 5 weekly event whole: **Yes** / **No** / **Did Not Run**

**What WeMailIt does with it:** a wrong time in step 4 means a time zone in the file is
written wrongly (the file keeps each event as SOGo stored it, and each time zone once;
when two definitions of one name differ, the later is renamed, such as "Name (2)", in
its own event); fixed from your notes. You can delete "M23 Test"
in SOGo afterwards if you want; WeMailIt does not need it.

### M24: Tags In SOGo And SOGo's Own Labels

**Checks:** that a tag put on mail in WeMailIt shows in SOGo, and that SOGo's own labels
show in WeMailIt (decisions D2 to D4 of `design/mockups/tags.html`). WeMailIt keeps tags
as IMAP keywords; how SOGo shows keywords it does not know, and which keywords its
default labels use, was not checked against a real SOGo.

**Needs:** A in the web client and in SOGo, two test mails in the Inbox. **Nothing is
sent** in this test.

1. In WeMailIt as A: **Settings → Tags**. If there are no tags yet, press **Add The Five
   Common Tags**. Then **New Tag** "Board Minutes".
2. In the mail window, put **Important** and **Board Minutes** on the first test mail
   (**T**, then the tags).
3. In **SOGo as A**, reload the Inbox and open that mail. Look at its labels.
4. In SOGo, put a label on the second test mail (one of SOGo's own, for example the
   second one in its list).
5. In WeMailIt, press **Sync**, then look at the second mail and at **Settings → Tags**,
   **Found In Your Mail**.

**Write down:**
- Step 3, Important in SOGo: **shown as Important** / **shown under another name** (which)
  / **not shown**
- Step 3, Board Minutes in SOGo: **shown** / **not shown**
- Step 5, SOGo's label in WeMailIt: **shown as a tag** / **under Found In Your Mail** (with
  the keyword WeMailIt shows) / **not shown**

**What WeMailIt does with it:** Important shown as Important: the five common tags match
SOGo. Another name, or a SOGo label WeMailIt does not see: the common tags' keywords are
changed to SOGo's, reported back first. Board Minutes not shown: SOGo shows only its own
labels; nothing changes in WeMailIt, but the help says so.

### M25: How Many Tags One Folder Can Hold

**Checks:** what Mailcow's Dovecot does when one folder holds many different keywords, and
whether WeMailIt then greys tags with **Not Accepted Here** (decision D8). Dovecot's
default mailbox format keeps a limited number of keywords per folder; Mailcow's limit
was not checked.

**Needs:** A in the web client, one test folder of your own (make it in SOGo, for example
"Tag Test") with one test mail in it. **Nothing is sent.** This test adds up to 20 tags;
remove them afterwards (step 5).

1. In WeMailIt as A, **Settings → Tags**: make tags until you have 20 (any names, for
   example "Test 1" to "Test 20").
2. Open the "Tag Test" folder, choose the test mail, press **T** and put every tag on it,
   one after the other.
3. Press **T** again and look at the list.
4. Look at the note after each tag, and the red strip if one shows.
5. Afterwards: put the tags off again, then in **Settings → Tags** remove the test tags
   with **Also Take It Off** for each.

**Write down:**
- Step 2, all 20 went on: **Yes** / **No** (after how many it stopped, and the words shown)
- Step 3, tags greyed with **Not Accepted Here**: **None** / **Some** (how many)
- Step 4, a message saying the folder keeps no new tags: **Yes** (the words) / **No**

**What WeMailIt does with it:** all 20 on: the limit is above 20 and nothing changes. A
stop with a clear message and greyed tags: works as built. A stop with an unclear message
or no greyed tags: the reading of the folder's answer is fixed from your notes.

### M26: Long Tag Names And Names In Other Languages

**Checks:** that Mailcow keeps the longest keyword WeMailIt makes, and keywords made from
names with letters outside English (decision D7). WeMailIt keeps names to 40 characters;
a keyword made from a name in another script is longer, in an encoded form. It also
checks two plain names that make unusual keywords: "NIL" (keyword `nil`) and a name of
only digits (keyword `2024`).

**Needs:** A in the web client and in SOGo, one test mail in the Inbox. **Nothing is
sent.**

1. In WeMailIt as A, **Settings → Tags**: **New Tag** with a name of exactly 40
   characters, "Quarterly Board Minutes And Annual Plans", a second one "Größe
   Prüfung", and a third in another script if you can type one (for example "会議").
2. Write down the keyword WeMailIt shows under each ("Other mail programs see …").
3. Put all three on the test mail. Press **Sync**.
4. In SOGo as A, open the mail; in WeMailIt, open it again after a reload of the page.
5. Make two more tags, "NIL" and "2024", put both on the same test mail, press **Sync**
   and reload the page. Afterwards remove all five test tags with **Also Take It Off**.

**Write down:**
- Step 3, all three went on: **Yes** / **No** (which not, and the words shown)
- Step 4, all three still on in WeMailIt after the reload: **Yes** / **No**
- Step 4, what SOGo shows for the second and third: **the name** / **the keyword** /
  **nothing**
- Step 5, NIL and 2024 still on after the reload: **Yes** / **No** (which not, and any
  red strip)

**What WeMailIt does with it:** all on and kept: works as built. A refused or lost
keyword: the longest keyword WeMailIt makes is shortened, reported back first.

### M27: Is IMAP METADATA Offered?

**Checks:** whether Mailcow's Dovecot offers IMAP `METADATA`, a standard place where a
mail program can keep settings on the mail server. WeMailIt keeps your tag list (names
and colours) on the WeMailIt server today; with METADATA it could later keep the list on
the mail server too, so other WeMailIt servers or desktop apps find it. Nothing is
decided on this yet.

**Needs:** shell access to the Mailcow host, or its administrator. **Nothing is sent or
changed.**

1. On the Mailcow host, in the Mailcow folder, run
   `docker compose exec dovecot-mailcow doveconf imap_metadata` (it only reads the
   setting). Or ask your Mailcow administrator whether Dovecot's `imap_metadata` setting
   is on.

**Write down:**
- METADATA offered: **Yes** / **No** / **Not known**

**What WeMailIt does with it:** only noted for later; nothing changes now.

### Passkeys And Security Keys (M28 To M33)

These need no Mailcow change, but they need a **real browser** and a **real key or
phone**, which the automatic tests only imitate. WeMailIt must be reached at its https
address (the one in `WEMAILIT_PUBLIC_URL`). Use the web client, signed in as person A with
a WeMailIt password. Write down the browser and device for each.

### M28: Add A Passkey And Sign In With It

1. **Settings → Sign-In Methods**, **Add A Passkey**. Confirm It Is You, give it a name,
   **Continue**, and let the browser save it (this computer, your phone or a password
   manager).
2. Sign out. On the sign-in page press **Sign In With A Passkey** without typing an
   address, and use the passkey.
3. Sign out again. Click into the email field: does the browser offer the passkey
   there? If so, pick it.

**Write down:**
- Step 1: **Added** (and, if it was your first key, recovery codes shown) / the message
- Step 2: **Mail opened** / the message
- Step 3: **Offered in the email field and signed in** / **Not offered**

### M29: A Security Key As The Second Step

1. Use person B, who signs in with the mailbox password (Mail Account). On Sign-In
   Methods, **Add A Security Key** (a USB key or the phone).
2. Sign out, sign in with the mailbox password. Is **Use Your Security Key** offered
   first? Use it.
3. Sign out, sign in again, press **Use Security Key**, and close the browser's window
   without using the key.

**Write down:**
- Step 2: **Offered first, mail opened** / what happened
- Step 3: the message shown (expected: "No key was used.")

### M30: Another Person's Key Is Refused

1. On the same computer, with A's passkey saved (M28), sign in as person C with the
   password and reach the second step (C needs two-step verification on, with a key of
   their own or an app).
2. Press **Use Security Key** and pick **A's** passkey in the browser's window, if the
   browser offers it.
3. On the sign-in page, press **Sign In With A Passkey** and pick a passkey saved for
   another WeMailIt server or an old address, if you have one.

**Write down:**
- Step 2: **Refused: "This key is not on your account"** / **Browser did not offer it** /
  what happened
- Step 3: **Refused with the one message** / **Not offered** / what happened

### M31: A Removed Key Is Refused

1. As A, remove the passkey from M28 on Sign-In Methods (Confirm It Is You). Leave it on
   the phone or in the password manager.
2. Sign out, press **Sign In With A Passkey**, and pick the removed passkey.
3. As an administrator: remove a key for another person on **Administration → People**
   (their panel, with a reason), then have that person try it.

**Write down:**
- Step 2: **Refused with the one message** / signed in (a fault)
- Step 3: **Refused** / signed in (a fault) · the panel shows it removed, by whom and
  why: **Yes** / **No**

### M32: Windows Hello, An Android Or iPhone Passkey

1. On Windows: add a passkey and choose **Windows Hello** (face, fingerprint or PIN).
   Sign out and sign in with it.
2. On a computer, add a passkey and choose **use a phone** (the QR code): save it on an
   Android phone, then on an iPhone if you have one. Sign in with each from the
   computer, then directly on the phone's browser.
3. On the phone, open WeMailIt as the installed web app (Add To Home Screen) and sign
   in with the passkey there.

**Write down:**
- Step 1: **Worked** / the message
- Step 2 Android: **Worked from computer** / **on phone** · iPhone: same
- Step 3: **Worked in the installed app** / what happened · the dialogs fill the bottom
  of the phone's screen with large buttons: **Yes** / **No**

### M33: A USB Security Key

1. As person A (WeMailIt password), add a USB key (for example a YubiKey) with **Add A
   Security Key**. Set its PIN if the browser asks. From a WeMailIt password session every
   key is saved on the key itself and signs in, so a key that cannot keep a passkey on
   itself is refused here with a message: write that down.
2. Sign out, press **Sign In With A Passkey** and use the key.
3. Remove it, then try it again.
4. As person B (Mail Account only), add the same kind of key with **Add A Security Key**.
   It is listed as **Second Step Only**. Sign out, sign in with B's mailbox password and use
   the key when the second step asks for it.

**Write down:**
- Step 1: **Added** / the message · the card says **Synced** or **On one device**: ___
- Step 2: **Signed in** / the message
- Step 3: **Refused** / worked (a fault)
- Step 4: **Second Step Only** shown and **worked as the second step** / the message

---

## Not In This List

Left out on purpose, because they would delete something or change Mailcow itself:

- **Deleting a meeting** (with and without **Tell The N Attendees It Is Cancelled**), and
  deleting an invitation with **Tell The Organizer I Decline**. These check that SOGo
  sends a cancellation or decline only when asked. They delete an event in SOGo
  (WeMailIt keeps a copy for 30 days), so they are not part of this list; they can be
  done later on test mailboxes if you want.
- **Mailcow Control changes** (Block Sign-In, Turn Off, app passwords, Link To Me, Reset
  Password, Release from quarantine): they change Mailcow and need a read-write key.
- **Subscribed calendars**: WeMailIt reads them from the internet itself; they never
  reach SOGo or Mailcow, so a Mailcow test adds nothing.

## Results Table

Copy this table into your reply and fill in the choices. One row per test; "-" for a
test you skipped.

| Test | Result (the choices from the test) | Notes |
|---|---|---|
| M1 Changed day of an outside meeting | Card: ___ · Answers after Accept: ___ · SOGo series accepted: ___ · Update This Day offered: ___ · **SOGo sent its own mail: ___** · Day moved, others kept: ___ · Still Accepted: ___ | |
| M2 Cancelled day, Put Back | Offered: ___ · **SOGo sent a decline: ___** · Day gone, others kept: ___ · In Recently Deleted: ___ · Mail after Put Back: ___ · People on the day put back: ___ | |
| M3 Outside answer recorded | Invitations to B: ___ (in B's calendar: ___) · to C: ___ · B's answer in SOGo: ___ · **C's answer in SOGo: ___** · Card still "not yet": ___ | |
| M4 Colleague answers one day | SOGo offers it: ___ · Mails A got: ___ · Only that day declined: ___ · WeMailIt showed: ___ | |
| M5 Alias, Add Only, Answer As | Led with Add Only: ___ · Second press: ___ · Mails to C: ___ · Copies / people: ___ / ___ · Note line kept: ___ · Alias invitation in A's calendar: ___ · Answers to B: ___ from ___ | |
| M6 Busy times | B's row: ___ · Made-up address: ___ · Title visible: ___ | |
| M7 Move to another calendar | Event: ___ · Only in second calendar: ___ · Meeting: ___ · Mails to B: ___ | |
| M8 Contact lists | SOGo list in WeMailIt: ___ · Members right: ___ · WeMailIt list in SOGo: ___ · SOGo change seen: ___ | |
| M9 Autoconfig, SMTP 465 | XML page: ___ · Detect: ___ · IMAP ___ · SMTP ___ · Added: ___ | |
| M10 Undo after moves | Archive Undo: ___ · Move To Undo: ___ · Back once each: ___ | |
| M11 Undo of read and flag | Offered: ___ · Unread again: ___ · Still flagged: ___ | |
| M12 Junk and Undo | Note mentions filter: ___ · Back in Inbox: ___ · Learned: ___ → ___ · Next mail spam: ___ | |
| M13 Confirmed sender | Always Load offered: ___ · Checking server: ___ · dmarc=pass: ___ · Same as IMAP host: ___ · Card warned: ___ | |
| M14 Vacation Reply | Page: ___ · Saved: ___ · Replies: ___ · SOGo showed: ___ | |
| M15 Filters | Saved: ___ · Filed: ___ | |
| M16 Calendar and contacts | Found: ___ · Event in SOGo: ___ · SOGo change seen: ___ · Contact both ways: ___ | |
| M17 Splitting a series | As expected: ___ | |
| M18 Import invites nobody | Imported: ___ · Mail to B or C: ___ · People on copy: ___ | |
| M19 Drafts and Sent | Drafts copies: ___ · Sent once, Drafts empty: ___ | |
| M20 New mail at once | First: ___ · After an hour: ___ | |
| M21 Mailcow Control read-only | Key recognised: ___ · Mailboxes match: ___ · Wrong-key message: ___ | |
| M22 Detect Settings (new server) | IMAP ___ · SMTP ___ · Sieve ___ · CalDAV/CardDAV ___ | |
| M23 Export and import into SOGo | File / events: ___ / ___ · Dates export: ___ · Imported: ___ · Other-zone time: ___ · Weekly whole, moved day: ___ · All-day: ___ · Second file whole: ___ | |
| M24 Tags in SOGo | Important in SOGo: ___ · Board Minutes in SOGo: ___ · SOGo label in WeMailIt: ___ | |
| M25 Tags per folder | All 20 on: ___ · Greyed: ___ · Message: ___ | |
| M26 Long and other-language names | All on: ___ · Kept after reload: ___ · SOGo shows: ___ · NIL and 2024 kept: ___ | |
| M27 METADATA | Offered: ___ | |
| M28 Add a passkey, sign in | Added: ___ · Button: ___ · Email field: ___ | |
| M29 Security key as second step | Offered first: ___ · Cancel message: ___ | |
| M30 Another person's key | Second step: ___ · Sign-in: ___ | |
| M31 Removed key | Own removal: ___ · Administrator removal: ___ · Panel: ___ | |
| M32 Windows Hello, Android, iPhone | Windows Hello: ___ · Android: ___ · iPhone: ___ · Installed app: ___ | |
| M33 USB key | Added: ___ · Signed in: ___ · After removal: ___ · Person B second step: ___ | |

Also write down your Mailcow version (shown in Mailcow's admin page) and whether you used the web client or the desktop app for each part.
