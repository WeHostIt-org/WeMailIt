# Calendar

WeMailIt shows the calendars on your Mailcow server (SOGo, CalDAV): your own and the
ones shared with you. You can look at them (round one) and, since **round two**, add,
change and delete events in your own calendars, with reminders. Calendar works in the
web client (after a WeMailIt or Mail Account sign-in) and in the desktop app. Sample
data and single sign-on sessions have no calendars.

## Finding Your Calendars

The first time you open **Calendar** (Ctrl+2 in the module rail, or the menu on a
phone), WeMailIt asks first: **Find Calendars** looks on the mail server your mail
comes from and signs in with the same saved password. Nothing is changed on the
server. Until you press it, nothing looks for calendars by itself. While WeMailIt
looks, the window shows each account and how far it is ("Finding the calendar
service", then "Getting events: 2 of 5 calendars"); during the very first sync the
calendars show as they are found, with grey placeholders until their events arrive.

Your own calendars start shown; calendars shared with you start hidden, so a busy
colleague's calendar does not fill yours. A hidden calendar is not downloaded, so it
takes no space and no time to sync. Tick it in the list to show it: WeMailIt then
syncs that account's calendars, and its events appear when the sync ends.

## The Calendar Window

- **The left pane**: the month picker (today is ringed, the days on screen are
  shaded, a dot marks days with events; choosing a day goes to it) and the calendars
  of each mail account, each in its colour with a box to show or hide it. Hiding is
  WeMailIt's own choice and does not change the calendar on the server; WeMailIt
  forgets the hidden calendar's events until you show it again. Calendars
  shared with you that you cannot change are marked with a lock (**Read Only**). On a
  phone, and when the window is narrow, the pane is in the drawer (**Calendars** in
  the top bar).
- **The toolbar**: **Today**, the previous and next arrows, the dates shown, and
  **Day**, **Work Week** (Monday to Friday), **Week**, **Month** and **Agenda** (the
  next two weeks, days with events only). The calendar opens on **Week** on a
  computer and **Agenda** on a phone; after that each device remembers the last view.
  The week starts on the day usual for your language and region (Monday when it is
  not known), and times are shown as 24-hour or AM/PM in the same way.
- **The grid**: the hours of the day, with your work hours light and the rest shaded,
  and the days outside your work week shaded all day (08:00 to 18:00, Monday to Friday,
  until you set them in Settings → Calendar); it opens scrolled to 07:30. All-day events and
  events of a whole day or more are in the row above the hours. Events at the same time
  are side by side. A coloured line shows the current time on today. Click a day's heading
  to open that day.
- **How events look**: in their calendar's colour; **tentative** events striped with
  a dashed edge; **cancelled** events grey and struck through (they stay until the
  calendar on the server removes them); a repeat mark on repeating events, with a dot
  when one day of the series was changed on its own; a lock on events of read-only
  calendars.
- **Month** shows up to three events a day; **N More** opens that day.
- **The details pane** (right) opens when you choose an event: when (with the
  repeat rule, such as "Every Weekday", and whether this day was changed or days were
  left out), where, which calendar and account, the organizer and attendees with their
  answers (shown only), and the description. Everything is shown as plain text:
  descriptions written as HTML elsewhere stay text, and only `http` and `https`
  addresses are links, which open in a new tab (web) or your default browser (desktop).
  Read-only and cancelled events say so. A repeating event whose rule WeMailIt cannot
  work out (rules it does not read, a rule that never repeats, or a series too long to
  count) is shown only at its first occurrence, and its details say so.
- **The status bar** says when calendars were last synced, how many calendars there
  are and how many are hidden, and the time zone the times are shown in.

### Time Zones

Times are shown in your device's time zone, or in the zone chosen in Settings →
Calendar → **Time Zone**: the days, the hours, the current-time line, reminders and
Recently Deleted then all follow that zone. An event made in another zone shows its own
times too, for example "15:00–16:00 (14:00–15:00 Europe/London)". (When the chosen zone
differs from the device's, a time that does not exist on the device on the day its own
clocks change can show an hour off.)

### Keys

Inside the calendar: **T** goes to today, **Alt+Left** and **Alt+Right** go back and
forward, and **1** to **5** choose Day, Work Week, Week, Month and Agenda. The arrow
keys move between events (Up and Down within a day, Left and Right to the next day
with events); in Month they move between days, and Enter opens the day. Enter opens
an event's details; Escape closes them and goes back to the event. **M** on an event
moves it with the keys (see [Moving Events](#moving-events)). **Ctrl+E** or **/** goes
to **Search Events** (see [Searching Events](#searching-events)). Anywhere in WeMailIt,
**F6** moves to the reminder notices while one is shown, and **F6** again goes back.

### Syncing

Once you have found your calendars, they sync **together with your mail** (see
Settings → Mail). The sync chip in the toolbar shows when they were last synced and
syncs them now. Opening the window does not sync every time: it starts a sync by
itself only when an account's calendars were never synced or not for 15 minutes. If a
sync takes very long, the window stops waiting for it after a few minutes and says so.
If one calendar cannot be synced, the others still are, and the window names the
problem of the one that failed. To stay quick, one view shows at most 3,000 events (400
of one repeating event), shared fairly between the calendars; when more would be in
the view, the window says some are left out. When many views are loaded at once, the
window waits a moment and asks again.

When your mail server no longer lists a calendar (it was deleted or unshared there, or
it falls past the 200 calendars WeMailIt takes from one account), WeMailIt keeps its copy
for 30 days but hides it: the calendar and its events are not shown, searched,
reminded of, exported or used for meetings, and nothing can be added or moved into it.
If the calendar is listed again within those 30 days, it comes back with its events and
is then synced afresh from the server. After 30 days the copy is forgotten (sooner if
too many calendars of one account go, or they hold more than the account's storage
limits; the ones that went first are forgotten first). WeMailIt never deletes anything
in Mailcow. A sync that fails, or finds no calendar service, never hides a calendar.
Calendars you subscribed to by address are not on your mail server and keep their own
rule (see **Subscribed Calendars And Calendar Files**).

| What you see | What it means |
|---|---|
| **Find Your Calendars** | Calendars were not looked for yet. **Find Calendars** looks. |
| **Looking For Calendars…** | The first sync is running. |
| **No Calendars Found** | Your mail server answered, but no calendar service was found. **What Was Tried** lists the addresses asked. |
| **The Mail Server Refused The Sign-In For Calendars** | The mail password was not accepted for calendars, although mail works with it. In Mailcow an app password allows only the services ticked for it: tick DAV, or use one that has it. |
| **The Calendar Service Cannot Be Reached** | The calendar service did not answer; your calendars as last synced are still shown, with the time, and **Try Again**. |
| **Offline** | Your device has no connection. The days already loaded stay; other days load when the connection is back. |
| **Cannot Load The Events** | The events could not be loaded. This is never shown as an empty calendar; **Try Again** asks again. |
| **Calendars Need Your Mail Account** | This sign-in (single sign-on without a linked mailbox, or the administrator recovery sign-in) cannot open mail, so it has no calendars. |

### On A Phone

The calendar opens on **Agenda**. The chips under the top bar switch between
**Agenda**, **Day** and **Month**. **Day** has a strip of the week's days, buttons for
the previous and next day, and you can swipe left or right. **Month** shows the month
with dots on the days with events, and the chosen day's events below. An event's
details fill the screen, with **Back**.

### Searching Events

In Calendar, the search box at the top is **Search Events** (**Ctrl+E** or **/** goes
to it; on a phone, the search button in the top bar). It searches the copy of your
events that WeMailIt keeps: on WeMailIt Server for the web, on this computer for the
desktop app. It looks from **2 years back to 2 years ahead**, in the calendars you show,
through titles, places, notes, the organizer and the people invited.

- Every word you type must be found (the last one also as the start of a word), in the
  same way as in mail search; accents and capitals do not matter.
- The results open in a panel over the week: **Upcoming** first (soonest first), then
  **Past** (newest first). A repeating event shows once, at its next time (or its last
  one, when it is over); a day of it that was changed on its own shows by its own text.
  Meetings you declined are found only with **Show Declined Meetings** on.
- The words found are marked (with their own background and bold, not only a colour),
  and a result found in its notes or its people shows that piece of text.
- Choosing a result moves the calendar to its day and opens it; the results stay until
  you close them (**Close Search** or Escape).
- Hidden calendars are not searched; the panel names them. **Search It Too** (or
  **Search Them Too**) shows them (they stay shown in the week afterwards): while their
  events are synced the panel says so, and the search runs again once the sync is done.
- Cancelled events and meetings you declined say **Cancelled** or **Declined** in the
  results, and a repeating event says how it repeats ("Repeats Every Week On Tuesday").
  A day that was called off is never shown as a series' next time while another one is
  still on.
- With the keyboard: **Down** in the box moves to the results, the arrows, Home and End
  move between them, **Enter** opens one, **Up** on the first goes back to the box and
  **Escape** closes the search.
- On a phone the search fills the screen, with **Back**.
- On the web the search needs a connection. The desktop app searches the events on this
  computer also offline, and says when they were last synced.
- To stay quick, a search shows at most 100 upcoming and 100 past events, and stops
  after reading a set amount or after a few seconds. When it stopped early it always
  says so: with results, "Not everything could be searched" under them; with none,
  **Search Did Not Finish** with **Try Again** (never "No Events Match"). When many
  searches run at once it waits a moment and tries again by itself. Searching more than
  200 characters or 10 words is refused.
- People invited to a meeting beyond its first 100 are not searched.

## Adding And Changing Events

- **New Event** (in the toolbar, **N** inside the calendar, or the round **+** button on
  a phone) opens the editor on the day shown, at the next whole hour today or 09:00 on
  another day, for one hour. Choose the calendar it goes in: only your own calendars
  are offered, never ones shared with you read-only.
- **Edit** and **Delete** are in an event's details.
- **The editor** has the title, the calendar, **All Day**, the start and end (for an
  all-day event, the first and last day), **Change Time Zone** (an event can start and
  end in different zones, for a flight), **Repeat**, the location, the reminder,
  **Show As** (Busy or Free) and the description. Moving the start moves the end with
  it, so the event keeps its length. A time that does not exist on a day the clocks
  change is refused, with the reason.
- **Repeat** offers Every Day, Every Weekday (Monday To Friday), Every Week, Every
  Month (on the date or on a weekday such as the second Tuesday), Every Year and
  **Custom…**: every 1 to 99 days, weeks, months or years, the days of the week, and
  an end (never, on a date, or after a number of times). A series whose rule was made in
  another program and that the editor cannot show keeps its rule as it is; WeMailIt says
  so. The Custom panel says the rule in words with the day it really uses, for example
  "Every Month On The 26th".
- **Changing the start date** carries the repeat along when it follows the start: "Every
  Month On The 26th" becomes "Every Month On The 1st" when the event moves to the 1st, and
  "Every Week On Thursday" becomes the new weekday. Several weekdays, or Monday To
  Friday, stay as they are.
- A floating event (one made elsewhere without a time zone, the same clock time wherever
  you are) says **Time Zone: None (Floating Time)**; **Change Time Zone** gives it one.
- **Save** checks only what you changed, as the mail server does: an event made elsewhere
  with no length or no title can still get a new reminder without changing its times.
- **Save** saves the event on the mail server at once, so your other devices see it
  too. Nothing is saved while you are offline.
- **Cancel** or **Escape** with changes made asks **Discard Your Changes?** first. Going
  to another part of WeMailIt, signing out or closing the window asks the same.
- On a phone the editor fills the screen, with **Close** and **Save** in the top bar.
  While it is open, Tab stays in the editor and the calendar behind it cannot be reached
  (also not by a screen reader); reminder notices still show over it, and **F6** reaches
  them.

### Repeating Events

Changing or deleting one day of a repeating event asks **This Event Only** or **All
Events In The Series**; changing a later day of your own series also offers **This One
And All After It** between the two.

- **This Event Only** changes only that day; the other days stay as they are. Its
  repeat cannot be changed (that belongs to the series).
- **This One And All After It** opens the editor for the series from that day on
  (**Edit This One And All After It**); earlier days stay as they are. Saving splits the
  series in two: the series ends the day before, and a new series starts on that day with
  your change. Days changed on their own or left out keep to their side of the split
  (those from that day on move along with the new series). The first day of a series is
  the whole series, so it is not offered there, nor for a day changed on its own. A
  series with people invited is never split, because the calendar server would send them
  a new series: the question says so, and you can change only this one or the whole
  series. See [Splitting A Series](#splitting-a-series) for what happens if it stops half
  way.
- **All Events In The Series** changes every day. Days you changed on their own keep
  their own changes; moving the series moves them along with it, and the editor says
  so.
- **Deleting This Event Only** removes the day from the series. If that day was changed
  on its own, it is first kept under Recently Deleted (with its own time, place and
  notes), and **Put Back** brings it back as an event of its own; the question says so.
  A day that was not changed on its own is simply left out of the series.
- A day of a series that reached you on its own (without the rest of the series) is
  treated as an event of its own: there is no question about the series. When it is
  someone else's meeting, only the organizer can change it (see
  [What Cannot Be Changed Here](#what-cannot-be-changed-here)); you can answer it or
  delete it.
- If you change **This Event Only** and that day was meanwhile changed on its own
  elsewhere in a way the open editor cannot show, **Was Changed Elsewhere** says so and
  offers only **Close The Editor** (and **Keep Editing**); open the event again to change
  that day. The editor never turns into one for the whole series: the version shown is
  that day's own.
- Moving a series whose repeat was made in another program (**Repeats (Rule Made Elsewhere)**)
  moves its end date along with it, so the last day stays the last day. A repeat with
  times of its own (for example several times a day) keeps the series' start and end
  times as they are.

### Deleting And Recently Deleted

Delete always asks first and says which calendar the event is deleted from (for a
repeating event in the **Delete A Repeating Event** question). Calendars have no Trash
on the mail server, so WeMailIt keeps a copy of each event you delete (or each whole
series) for 30 days under **Recently Deleted Events** (in the left pane, and in the
message after a delete). **Put Back** saves it in its calendar on the mail server again.
If WeMailIt cannot keep the copy, nothing is deleted and it says so. A single day deleted
from a series is kept there only when it was changed on its own (it comes back as an
event of its own); a plain day of the series is just left out of it. If the mail server
did not answer when such a day was deleted, **Put Back** first checks the series: when
the day is still in it (the delete did not happen), it answers **Already In The
Calendar** and drops the copy, so the day never shows twice.

### Changed Elsewhere

If the event was changed on the mail server (in another program or on another
device) after you opened it, nothing is saved and **Was Changed Elsewhere** shows the
version on the server beside your changes. **Use The Server's Version** shows it in the
editor, **Save Mine Over It** saves your changes over it, and **Keep Editing** goes back.
An event deleted elsewhere meanwhile is reported as no longer on the server.

### What Cannot Be Changed Here

**Edit** and **Delete** are greyed out, with the reason, for:

- events of calendars shared with you read-only;
- cancelled events, and repeating events whose rule WeMailIt cannot work out (a
  cancelled event can still be removed, see [Meetings](#meetings));
- everything while you are offline.

**Edit** alone is greyed out for **meetings organized by someone else**: "Only the
organizer can change this event. You can change your answer." You can answer them and
delete them, but only as a whole: one day of someone else's repeating meeting cannot be
deleted on its own.

The people invited cannot be changed in the editor when the meeting has more than 100
of them, when some were invited in another program by something other than an email
address (a group or a room), or for **This Event Only** of a series; the field says which
of these applies.

Parts of an event the editor cannot show faithfully (for example several reminders,
or a reminder at a fixed time) are kept as they are and cannot be changed in the
editor; the editor says which.

## Moving Events

### To Another Time

In Day, Work Week, Week and Month, drag an event to another time or day; it is saved
as soon as you let go, and the note at the bottom says where it went, with **Undo** for
10 seconds. Times snap to quarters of an hour (hold **Alt** for five minutes). Drag the
bottom edge of an event in Day, Work Week or Week to make it longer or shorter (never
shorter than 15 minutes). An event dragged into the all-day row or to a day in Month
keeps its time of day. While it moves, a faint copy stays at its old place and a tip
shows the new day and time (while the bottom edge is dragged: the new end and the
length, "Ends 12:45 · 1 h 45 min"); **Escape** puts it back. Let go outside the days and
the calendar list and nothing moves. A press has to move a few pixels before the event
lifts, so a click still opens it. On a touch screen, press and hold an event until it
lifts, then move it. The bottom edge can be dragged past midnight into the next day.

With the keyboard, press **M** on an event (or **Move To Another Time** in its
details): the arrows move it (Left and Right by days, Up and Down by 15 minutes),
**Shift** with Up or Down changes its length, **Enter** saves and **Escape** cancels. A
screen reader hears where the event is, with its date, after every key. Past the days
shown, the view moves along with the event. **Escape** cancels from anywhere, and moving
the focus or clicking elsewhere cancels the move too (and says so). After the save the
focus stays on the event. Agenda is a list, not a grid of times: events are not dragged
or moved with **M** there.

Days and times are the ones shown, in the time zone the calendar shows. An event made
in another zone moves by the same number of days and minutes on its own zone's clock, so
an event moved across a change of the clocks keeps its time of day in its own zone.

A moved event is saved the way the editor saves it: over the version that was read,
with only its times changed. If it was changed elsewhere meanwhile, nothing is saved and
**Was Changed Elsewhere** offers **Move It Anyway** or **Cancel The Move**. **Move It
Anyway** makes the same change again over the version on the server now: only its times
move, and everything else of that version (its repeat rule, people and text) stays as it
is there. If the save fails (for example the mail server does not answer), the event
goes back to where it was, the note says why, and **Try Again** saves it again. The
**Undo** note stays while the pointer is on it or it has the focus.

- **A repeating event** asks first: **Only This One** (chosen at first), **This One And
  All After It** (a later day of your own series without people, as in the editor: the
  series is split there, with no **Undo**) or **All Events In The Series**. Days of the
  series changed on their own keep their own times. A change
  of time on the same day can always go to the whole series. A move to another day goes
  to the whole series only when every day of it follows the start: every day, every
  week on the start's own weekday, every month on its day up to the 28th, every year on
  its date (not 29 February). A series on several weekdays (Monday, Wednesday and
  Friday; Monday to Friday), on a weekday's place in the month ("the 2nd Wednesday"), or
  with a rule made elsewhere offers only **Only This One**, and the question says why;
  change the series' days in the editor instead. The same holds for **This One And All
  After It**.
- **A meeting you organize** asks **Send The New Time To N People?** before anything is
  saved: **Cancel The Move**, **Edit The Event First** (the editor opens with the new
  time, nothing saved yet) or **Move And Send**. Nothing is sent without one of these.
  **Undo** of a moved meeting asks again, since the old time would go out too.
- **Events that cannot be moved** say why instead of lifting: events of calendars shared
  with you read only (with **Copy To My Calendar**), meetings organized by someone else
  (only the organizer can move them; also with **Copy To My Calendar**), cancelled
  events, repeating events whose rule WeMailIt cannot work out, and everything while you
  are offline.

### To Another Calendar

**Move To Calendar…** and **Copy To Calendar…** in an event's details open a list of
your calendars, by mail account. A calendar shared with you read only cannot be chosen
("Read Only"), nor the event's own calendar. You can also drag an event onto a calendar
in the list on the left: it moves there, and with **Ctrl** held it is copied.

- **Moving** takes the whole event, a repeating one with all its days and the days
  changed on their own (the note says "and all its days"). WeMailIt does not tell the
  people of a meeting: nothing about the meeting changes for them. Whether a Mailcow
  (SOGo) server sends anything itself when it moves a meeting is not known yet. A meeting (any event with people
  invited, or organized by someone else, in any of its days) moves only within its mail
  account, and only when the mail server moves it itself: it is never copied and
  removed. Moving it to a calendar of another account says **This Meeting Cannot Move To
  Another Account** and offers **Copy Without People** instead. An event that names only
  you as its organizer arrives in another account without the organizer, so it never
  looks like someone else's invitation there. The note offers **Undo** for 10 seconds,
  which moves it back.
- **An invitation you received** stays in the calendar it was added to: WeMailIt offers
  only **Copy To My Calendar…** for it (a copy of your own, without people). The engine
  and the server would let the mail server move it within the same account, but the
  Calendar window does not offer that, so the organizer's updates keep finding it.
- **Copying** makes a new event of its own. A copy of a meeting, or of an event of a
  calendar shared with you, has no people invited, and its notes say where it was
  copied from; it does not follow later changes and is not an invitation.
- **Copy To My Calendar…** is offered for events of calendars shared with you read only
  and for meetings organized by someone else.

A move never loses the event. Before anything is sent, WeMailIt writes down the move it
is about to make and keeps a copy of the event; while the move runs that copy is not
listed under **Recently Deleted**. Within one account WeMailIt asks the mail server to
move it. If the server does not do that, WeMailIt copies the event to the other
calendar, reads the copy back and compares it with what it sent, and only then removes
the original. Once the move is known to have happened, the copy is dropped: a moved
event never shows up under Recently Deleted, and **Put Back** can never make it twice.

The mail server's answers are read by what they mean. A refusal says what it is (sign in
again, not allowed to move it there, the server sent the request elsewhere). When the
server gives no answer, or one that says nothing, WeMailIt reads both calendars again
before saying anything: if the event is in the new calendar, it moved; if it is still in
the old one only, WeMailIt copies, checks and removes it as above. "Nothing was changed"
is said only when reading again showed it.

The copy is compared by its times (start, end, length), its repeat rule and days left out
or added, its title, place, notes, status, free or busy, privacy, organizer and people,
the number of attachments and its reminders (what they do and when). Servers may rewrite
the rest, which is not compared: the time stamps, the change counter, the program name,
the time zone definitions, `X-` properties, other parameters, line folding and the order
of lines. A copy that is not the same keeps the original where it was.

A move that ends half way, or without an answer, opens **Half Done**, which says only
what was read just now and why it stopped: in both calendars, moved, still in the old
calendar, in neither, or not known (the calendars could not be read). **Check Again**
reads both calendars again; **Remove The Original** is offered only when the copy was
compared and the original has not changed since; **Keep Both** (or **Leave It As It
Is**) forgets the move as it is; **Later** keeps it open. A removal the server already
made counts as done. While a move is open, its copy of the original is kept under
Recently Deleted, and the dialog says so; it goes once the move is finished. A move
WeMailIt was closed in the middle of (between the copy and the removal) is found the next
time the Calendar opens and shown as Half Done with the same choices. The copy kept for
an open move still counts towards the space of Recently Deleted until the move is
finished.

Moving between calendars has not met a real Mailcow (SOGo) server yet: whether SOGo moves
events itself is not known, so WeMailIt tries that first and copies, checks and removes
when SOGo refuses.

Moving or copying to another calendar always takes the whole series: one day of a
series, or a series from one day on, cannot be in another calendar than the rest of it.
To move only the days from one day on, change the series with **This One And All After
It** first, then move the new series.

### Splitting A Series

**This One And All After It** (from the editor or when moving a day) splits a series in
two, in this order, so nothing is lost:

1. WeMailIt writes down the split it is about to make and keeps a copy of the series as
   it was (not listed under **Recently Deleted** while the split runs).
2. It writes the new series (from that day on, with your change), reads it back and
   compares it with what it sent.
3. Only then does it end the original series the day before: when the series ends after
   a number of times, the original keeps the times before that day and the new series
   the rest; otherwise the original ends the day before (for an event with a time, a
   second before that day's start in the event's own time zone, so a change of the clocks
   does not move it).
4. Once both are done, the copy is dropped.

If the mail server refuses the new series, nothing was changed and the note says why. If
it stops after the new series was written, **Half Done** says what was read just now:
**The Split Is Not Finished** (the new series is there and the original still has those
days, so they show twice), **The Split Happened** (only when the original ends exactly
as this split ended it), **The Series Was Not Split**, **The Original Series Is Gone**
(it was deleted or moved elsewhere meanwhile, so this is not a split), or not known. When
another app ended or changed the original meanwhile, it is not taken as this split: the
days may show twice, and Half Done says so. **Check Again** reads the calendar again;
**Finish The Split** ends the original before that day, and is offered only when the new
series was compared and the original has not changed since; **Keep Both** (or **Leave It
As It Is**) changes nothing; **Later** keeps it open, and it is shown again the next time
the Calendar opens. While it is open, the copy of the series as it was is kept under
**Recently Deleted**; when the original is gone, Leave It As It Is keeps that copy there,
to put back. Nothing is deleted for good.

While a move or split of an event is not finished (running, or open in Half Done), another
move or split of the same event is refused until the first is settled.

Adding people to the new series sends them invitations, so it counts toward your sending
limits as any change of a meeting does; over the limits, nothing is changed.

Splitting has been tested only against a fake server shaped like SOGo. Whether a real
Mailcow (SOGo) keeps the days changed on their own when the original series is ended
earlier, and how its other devices show the two series, is not known yet.

A split has no **Undo**. To go back, do both steps, in this order:

1. Delete the new series (**All Events In The Series**; it goes to **Recently Deleted**).
2. Open the original series and set its repeat end back to what it was (no end, the date
   it had, or the number of times it had in all). Until you do, the original stops before
   the day of the split, so the days from it on are missing.

Deleting the new series alone loses every day from the split on.

## Meetings

### Inviting People

The editor has **Attendees**: type an address and press Enter, comma or Tab. You can
also paste several addresses at once, as a mail's To line has them (`Dana Reyes
<dana@example.com>, "Lee, Sam" <sam@example.com>`): each address becomes one entry and
the names are left out. A wrong address is marked and blocks **Save**; one already in
the list is ignored; your own address cannot be added (you are the organizer: the
account of the calendar the event is in).

With people in the list, **Save** says **Save And Send Invitations** for a new meeting,
with the line "Your calendar server sends the invitations to N people when you save (the
calendar server does this, not WeMailIt)". For a meeting you change it says **Save And
Send Updates** only when the change is one the people invited see: the title, the
place, the time, how it repeats, or who is invited. A change of only your own reminder,
**Show As** or the notes says **Save**, and the line says nothing is sent for it.

WeMailIt only saves the people on the event; your calendar server (SOGo on Mailcow)
sends the invitations, the updates and the cancellations, and records the answers.
When you move a meeting or change how it repeats, everyone is asked again (their answers
are reset to "not answered yet").

Deleting your meeting asks first, with **Tell The N Attendees It Is Cancelled** ticked:
the calendar server sends them a cancellation. Unticked, nobody is told. Deleting one
day of your repeating meeting always tells them. A copy is kept under Recently Deleted
as for any event; **Put Back** saves the meeting again, so the calendar server sends the
invitations again. That is why putting back a meeting of yours with people asks first
(**Put Back "<title>"?**): it says how many people are invited again and that their
earlier answers are not kept. **Put Back And Invite Again** puts it back; **Keep In
Recently Deleted** changes nothing. Several events at once ask once, naming the meetings
of yours among them. A meeting someone else organized asks too, and says it comes back
with your earlier answer; "nothing is sent" is said only when WeMailIt answers for that
meeting. The server refuses to put back a meeting with people unless the request says
`inviteAgain`, so a stale screen or another program cannot invite anyone again by
accident.

### Answering

A meeting someone else organized shows **Your Answer** in its details: **Accept**,
**Tentative** and **Decline**, the one you gave pressed. The line under it says who
sends your answer to the organizer: "Your calendar server" when the server put the
meeting in your calendar, or "WeMailIt" when you added it from a mail. An answer is for
the whole meeting: in a repeating meeting it is for every day of the series, also when
you open a day that was changed on its own, and the line says so. Meetings you have not
answered and tentative ones are drawn striped. On a phone the answer buttons are at the
bottom of the details.

The message after an answer says what happened: who sends your answer (WeMailIt, or
your calendar server on the mail server), that none was sent, or that sending it
**failed** (then the organizer has not been told; answer again to send it).

Declined meetings are no longer shown in the calendar and do not remind you. The
message after a decline has **Undo**, which gives your earlier answer again (or, when
you had not answered before, **Show Declined Meetings**). **Show Declined Meetings**,
under the calendars in the left pane, shows them again, grey and struck through, so you
can open one and answer again; WeMailIt remembers it on this device.

Deleting a meeting someone else organized (**Delete An Invitation**) asks first, with
**Tell The Organizer I Decline** ticked. Such a meeting is always deleted whole, never
one day of it.

A cancelled meeting says **Cancelled By The Organizer** and offers **Remove From
Calendar**, which asks first and tells nobody. A copy is kept under Recently Deleted.

### Invitations In Mail

A mail with an invitation (`text/calendar`) shows an invitation card above its text:
the title, when (in your time zone, and in the organizer's when it differs), where, the
organizer, how many people are invited and **Your Day**, the events of your shown
calendars at the same time. Nothing is ever added to your calendar or sent when a mail
arrives or when you open it: only the buttons do something.

- **New** (an invitation not in your calendar yet): choose the calendar it goes in
  (**Add To**: the shown calendars of the account the mail came to that you can write
  to, calendars shared with you with write access included; the first one listed is
  chosen), then **Accept**, **Tentative** or **Decline**. Accepting adds it there;
  declining adds nothing, and the card says "Nothing was added to your calendar".
  **Send A Reply To** the organizer is ticked; WeMailIt sends the answer itself, through
  the same sending path and limits as any mail, only to the organizer. **Add A Comment**
  goes with it. Declining with **Send A Reply To** unticked does nothing at all, and the
  card says so.
- **Already in your calendar** (the calendar server put it there): answering changes
  your answer there and the calendar server tells the organizer; a comment cannot go
  with it, so none is offered.
- **Updated**: the old and new title, time and place are shown. **Update My Calendar**
  changes your copy (nothing is sent). When the time of the whole meeting changed, your
  earlier answer no longer counts and you are asked again. Answering waits until you
  have updated.
- **Outdated**: an invitation older than the copy in your calendar (the organizer changed
  the meeting again later) says so and offers no answer; open the meeting in the calendar
  to see the newer version and answer there.
- **Cancelled**: **Remove From Calendar** (asks first, tells nobody).
- **One Day Changed** or **One Day Cancelled** (a mail about one day of a series that is
  in your calendar): **Update This Day In My Calendar** writes the organizer's version of
  that day into your copy of the series (the other days stay, and so do your reminders
  for that day; your answer is kept, also when that day's time changed: the organizer
  still has your answer to the series, and the card says so); **Remove This Day From My
  Calendar…** asks first, then leaves that day out of the series. Neither sends
  anything. The removed day is kept for 30 days under Recently Deleted, as your own
  event without the organizer or the people (as it was in your calendar, with its own
  time, place, notes and reminders), so putting it back sends nothing; when no copy can
  be kept, nothing is removed. Both are offered only when the series is in your own
  calendar, WeMailIt answers for it (it came from a mail), the mail is newer than your
  copy of that day and the day is one of the series; the same time written in another
  time zone is the same day. When the calendar server keeps the series up to date
  itself, the card says so and offers nothing. A mail about "this day and every day
  after it" offers nothing and says so: WeMailIt changes one day only.
- **Not your address** (an invitation that does not name your account's address, for
  example one sent to a list or team address): the card says your address is not among
  the people invited and leads with **Add To My Calendar Only**, which adds the event to
  the calendar under **Add To** as your own event, without the organizer or the people
  and with a note that it was added without answering. Nothing is sent for it, then or
  later, and it does not follow the organizer's changes. Pressing it twice adds one
  copy. When the mail came through a list, **Invited** names the list's address
  ("via <address>"), only when it is a real address that the mail was sent to and the
  invitation names. **Answer As…** offers your
  account's address; choosing it shows **Accept**, **Tentative** and **Decline**, and the
  organizer then gets an answer from a person they did not invite. The server refuses an
  answer to such an invitation unless the request says `answerAsSelf`, so it is never
  given by accident.
- **An answer to your invitation**: who answered (name and address) what, and how
  everyone answered so far. Your calendar server records it; there is nothing to do.
- **In Junk**: the details only, no answer buttons, and **Not Junk**, which moves the
  mail to the inbox; the card then offers the answers.

"You Answer As <address>" shows under the answer buttons once **Answer As…** was chosen
for an invitation that does not name your account's address. The same choice is asked
in the calendar: **Your Answer** of a meeting that does not name your address shows
**Answer As…** first, and the server refuses that answer too unless the request says
`answerAsSelf`. WeMailIt knows no other addresses (aliases) of a mailbox,
so it always answers as the account's own address and never offers another one; an
invitation sent to an alias of yours is treated as not your address.

Only mails with an invitation get a card, and WeMailIt asks the server for one only for
those.

Invitations are treated as coming from strangers. The card shows who sent the mail and
who the organizer is; when they differ, it says "Sent by <address>, not by the
organizer" and offers nothing. On an answer to your invitation the sender is compared
with the person answering instead: "Sent by <address>, not by <the person answering>,
who the answer is from". An update or cancellation applies only to the same event in
your own calendar, only from its organizer and only when it is newer than your copy (by
its sequence number and time stamp).

The sender of a mail is only what the mail says, and anyone can write any address
there. When your mail server did not confirm the sender (its sender checks, such as
DKIM and DMARC, did not pass), the card warns that WeMailIt cannot confirm who sent it,
and **Update My Calendar** and **Remove From Calendar** ask again before they change
your calendar (**Update Anyway**, **Remove Anyway**).

Everything in an invitation is shown as plain text: nothing in it is fetched from the
internet, no attachment of it is opened, and links in it are not links. A mail with
several invitations shows the first WeMailIt can read. An invitation with more than one
organizer offers nothing, and so does one with lines WeMailIt does not read one way only
(a grouped name such as `X.ATTENDEE`, a lone carriage return inside a line, or another
part hidden inside the event): the card says "WeMailIt cannot read this invitation
safely". An invitation whose identifier starts with `wemailit-added-` (the name
WeMailIt gives its own copies) offers nothing either. In the calendar, a meeting with
more than one organizer cannot be answered, and an answer is about the series: when
the series does not name your address, **Answer As…** is asked even if the day you
clicked does, and the answer is never added to a day that leaves you out. **Update My
Calendar** never adds your address to a version that leaves it out, so **Answer As…** is
still asked afterwards. When a day is written into your copy, a time zone WeMailIt knows
by name gets WeMailIt's own definition, never the one in the invitation. Answering just one day of a series you have is not offered
yet (an answer is for the whole series): answer that day in SOGo (Mailcow's web
calendar) or another calendar program. An invitation to one day of a series you do not
have is new to you and can be answered like any new invitation: accepting adds that
day as one event. Answers that suggest another time (counter proposals) are not shown.

### Needs A Real SOGo Test

Meetings were tested only against a fake server shaped like SOGo, not against a real
Mailcow. WeMailIt relies on SOGo sending the invitations, updates and cancellations of
your meetings, and on SOGo not sending an answer that WeMailIt sends itself (and the
other way round). Until this is tested on a real server:

- an answer you give may reach the organizer **twice** (once from WeMailIt, once from
  SOGo), or an invitation may reach the people you invite twice;
- removing a cancelled meeting could still send the organizer a decline;
- a colleague's invitation that arrives before your calendar has synced may show as new,
  and accepting it may add it a second time; let the calendar sync first (or open the
  calendar) when you can;
- an event added with **Add To My Calendar Only** gets an identifier of its own, made
  from your address, the organizer's address and the invitation's identifier (the same
  after you add the account again, and on another computer), and notes the invitation's
  (as `X-WEMAILIT-ADDED-FROM`), so a later invitation to your own address stays
  answerable. Only such an event without an organizer counts as your own copy. SOGo has
  to keep that note, accept the second event and refuse a second one under the same
  name;
- SOGo folds long lines; a meeting you removed is found again by the start of its
  identifier and then read in full, so a very long identifier still counts as removed;
- a day removed with **Remove This Day From My Calendar…** and put back is your own
  event without people; SOGo must not send anything for it;
- an answer from someone outside your mail server may not be recorded by SOGo at all;
  then the card's "it shows after the next calendar sync" is wrong. Recording such an
  answer yourself, and answering just one day of a series, wait for this test.

Calendar files and subscribed calendars need the same real test. WeMailIt sends an
imported event, or an event copied from a subscribed calendar with **Copy To**, to the
mail server only when every line ends in a full line break, no `ORGANIZER`, `ATTENDEE` or
`METHOD` line is left (also not folded over two lines or written with a group such as
`X.ATTENDEE`), and no event hides inside another part of the file. A real SOGo should
still be checked to take such an event as an event of yours, and to send nobody an
invitation for an imported or copied event, also for a file whose lines end in a lone
carriage return or that hides a person in one.

### Scheduling Assistant

The editor of a timed event has two pages at the top: **Details** and **Scheduling
Assistant**. The Scheduling Assistant shows the meeting's day from 08:00 to 19:00, in
your time zone, with one row for you (**You**, **Organiser**) and one for each person
invited (**Required**):

- **Busy** (solid), **Tentative** (striped) and **Away** (barred) times only. Never what
  anyone's events are: no titles, places, notes or people, not even your own. WeMailIt's
  server keeps only these times from what the mail server answers, whatever else it
  sends.
- When you change a meeting that is already saved, its own saved time is left out of
  everyone's busy times, so it never clashes with itself.
- People on another mail server (an address with another domain than the calendar's
  account) show **Not known: outside your mail server**. They are never named to any
  server. People your mail server does not answer for show **Not known**. An address
  that is mistyped shows **Not an email address** and is not asked about. Busy times
  are asked for the first 30 people invited; when more are invited, the assistant says
  so.
- The meeting is the band over the rows. Drag it, or focus it and use the arrow keys
  (a quarter of an hour, on the quarter hours of your clock), Page Up and Page Down (an
  hour), Home and End (the start or end of the day); the length stays. A meeting before
  08:00 or after 19:00 moves into the day. When WeMailIt cannot change the time of the
  event, nothing moves it and no times are offered.
- **Free For Everyone Required** offers up to three half-hour starts (such as "Thu
  14:30 – 15:30"), between 08:00 and 19:00 that day, when you and everyone required
  whose busy times are known are free, the nearest to the meeting's time first. People
  not known (or whose busy times were too many to read) are not counted, and the line
  under the times names them. **Next Day** moves the meeting to the same time the next
  day (on a day the clocks skip that time, to the first time after it).
- When the meeting clashes, a line says so, for example "14:00 clashes with
  lee@example.org (busy until 14:30)".
- Each row has a text summary for screen readers ("Busy 09:30 to 10:30, Tentative 13:00
  to 14:00").
- On a phone it is a list of the people with **Free**, **Busy**, **Tentative**, **Away**
  or **Not known** for the chosen time.

The busy times are asked of the mail server of the calendar's account only (the
standard CalDAV way, a free/busy question to your schedule outbox), through that account
and its saved password. Each time the day or the people change, it asks again (once they
have stayed put for a moment); nothing is kept. A calendar server that does not answer
such questions shows **Busy Times Are Not Available**, and nothing else: you can still
invite people and choose a time yourself. A refused password
or a server that does not answer in time (20 seconds) says so, with **Try Again** when
it may help. Offline, it waits for the connection. At most 30 questions a minute are
asked per person.

Saving works as in **Details**: the same **Save And Send Invitations** button. When
something needs correcting, Save goes back to **Details** with the focus on it.

Whether Mailcow's SOGo answers busy-time questions this way has not been tested on a
real server yet ([development notes](development.md#scheduling-assistant-real-sogo-checks)).

## Reminders

A reminder shows as a notice in the corner of the WeMailIt window, never as a dialog
in your way: the event, when it starts, where, and **Snooze** (5, 10 or 15 minutes, 1
hour, or until it starts; "Until It Starts" is offered only when the event starts
within a week, the longest snooze WeMailIt keeps), **Dismiss** and **Open** (goes to the
event). With several reminders at once the newest is at the top, at most five are shown
(then "N More"), and **Dismiss All** clears them. In the web client the tab's title
shows the newest reminder too; in the desktop app the taskbar button flashes when a new
reminder shows while the WeMailIt window is not in front.

A screen reader hears each new reminder once, politely, without the notice taking the
focus from what you are typing; it is not read again as "In 15 Minutes" counts down.
**F6** moves to the notices, and **F6** there goes back to where you were.

An event's title and place can come from someone else (an invitation). Outside the
window, in system notifications and the tab title, they are shown as one short line of
plain text (at most 60 characters of the title and 80 of the place), with "Calendar
Reminder" in the notification, so they cannot pass for a message from WeMailIt itself. Snooze and Dismiss are remembered by WeMailIt (in the web client
for your WeMailIt account, in the desktop app on this computer), so a reminder you
dismissed does not come back on your other open windows.

Nothing reminds you while WeMailIt is closed: there is no background service. Reminders
that were due meanwhile show when you open WeMailIt, marked **Missed While WeMailIt Was
Closed**, as long as the event has not ended and the reminder was due in the last 7
days. Reminders are saved with the event, so
other calendar programs (such as SOGo or your phone) remind you too. Calendars shared
with you read-only do not remind you.

## Subscribed Calendars And Calendar Files

### Subscribe To A Calendar

The **+** beside **Calendars** in the left pane offers **Subscribe To A Calendar…**: a
calendar published on the internet, such as public holidays or a team's fixtures, by its
address. Give the **Calendar Address** (`https://…`; addresses starting with `webcal://`
are accepted and read over https), a **Name** (else the calendar's own name, else the
site), how often to **Refresh** (**Every Day**, the default; **Every 6 Hours**, the most
often; or **Every Week**) and the **Account** it is shown under. The calendar is read at
once; while it is read the dialog says so (up to 5 MB and 20 seconds).

- **Who reads it**: in the web client the WeMailIt server, in the desktop app this
  computer; never the mail server. Only `https` addresses on the internet, on the usual
  port (443) and without a user name or password in them, can be used. Addresses on a
  private network, this computer or the server itself (loopback), link-local addresses and
  cloud metadata addresses are refused, also when the site sends WeMailIt on to such an
  address or its name leads to one (a name that leads to a private network is answered
  "The site did not answer.", as a site that is not there, so the answer tells nothing
  about the network behind the WeMailIt server); a refused address keeps nothing. At
  most 3 redirects, 5 MB and 20 seconds per read, and at most 2,000 events.
- **How often you can ask**: at most 10 reads you start (subscribing, refused attempts
  included, and **Refresh Now**) in 10 minutes, and one subscription at most once a minute
  with **Refresh Now**; past that WeMailIt says to try again in a moment and reads nothing.
  The reads WeMailIt does by itself do not count.
- **Sparing the sites**: however many people subscribe to calendars on one site,
  WeMailIt (the whole server, or the desktop app) asks that site at most 2 things at once
  and 120 in 10 minutes, and any one internet address (which may carry many sites) at
  most 4 at once and 240 in 10 minutes. One person takes at most 12 of a site's 120, so
  others always have room. A site that answers "too many requests" or "not available
  now" is left alone by everyone for a while (1 to 15 minutes, as the site asks). When a
  site has had its share, WeMailIt asks it nothing and tries again later ("try again in a
  moment" for **Refresh Now**).
- **Where it is kept**: by WeMailIt only, never on the mail server, so it does not reach
  SOGo or your phone. At most 20 subscriptions per account, those removed in the last 30
  days included. The address can hold a private key, so WeMailIt keeps it sealed with a
  key of the account kept where the account's mail password is (the server's sealed
  secrets in the web client, Windows Credential Manager in the desktop app). When that key
  is gone (the person was blocked, or the account's mail server was changed), the
  subscription says it can no longer read its address: remove it and subscribe again.
- A calendar with no events can be subscribed to (it may get events later). An empty
  answer from a site whose calendar had events keeps the events read before.
- A subscribed calendar is **read only** and shows a link mark. Its events are shown as
  plain text: links and attachments inside them are shown as text, never followed or
  fetched. Hide it with its box as any calendar; its events are kept.
- When the calendar names its own time zone (`X-WR-TIMEZONE`, as Google Calendar and
  Apple Calendar publish it), times its events give without a zone are read in that zone,
  as the publisher meant: a 09:00 meeting of a New York calendar shows at 15:00 in
  Berlin. A zone WeMailIt does not know is ignored, and such times are then shown at the
  same clock time wherever you are, as before. All-day events stay all-day. A meeting
  whose start names its own zone keeps it, and so do its cancelled and moved dates. Times
  before 1900 or after 2200 are kept as written.
- It is read again by itself when its time comes (in the web client after the account's
  background sync; in the desktop app after the calendar sync), and at once with
  **Refresh Now** in its **…** menu. A refresh shows the site's changes, removals included
  (WeMailIt's copy drops the events the site removed).
- When it cannot be read, a note says since when and why, and that the events read before
  are still shown, with **Try Now**; its row shows a warning mark. A failed refresh is
  tried again after 6 hours, then after 12, 24, 48 and 96 hours, and then once a week
  while it keeps failing (each wait a little longer at random, so many calendars of one
  site are not all tried at once); one good read starts the waits over. A site that asks
  WeMailIt to come back later (with `Retry-After`) is not asked before then, at most a
  week, not even by **Try Now**, which then shows the site's last answer; one that asks
  without saying how long is not asked by **Try Now** for 5 minutes. An unchanged
  calendar is not sent again: WeMailIt asks the site whether it changed since the last
  read.
- When there is no room to keep all of a calendar's events, the note says so, what fits
  is shown, and the calendar is still read as often as you chose.
- WeMailIt asks one site only so often, for everyone together. When a site has had its
  share for now, it is not asked (**Refresh Now** says WeMailIt is busy), and the
  calendar is tried again by itself within 15 minutes, which is not counted as a failure;
  your calendars on other sites are read meanwhile.
- **…** → **Change Subscription…** renames it or changes how often it is read; to read
  another address, remove it and subscribe again. **Remove Subscription…** takes it and its
  events out of WeMailIt; nothing on the mail server changes. It is kept for 30 days under
  **Recently Deleted Events** → **Removed Subscriptions**, where **Put Back** brings it back
  with its events.

### Import A Calendar File

**…** on one of your calendars → **Import From File…** (or **+** → **Import From File…**,
or dropping an `.ics` file on the Calendar window, onto a calendar in the left pane to
choose it) reads a calendar file and shows what it holds before anything is written:
`Import "file.ics"`, the events found, **Add To** (the calendar they go to), how many are
**New** and how many are **Already In** that calendar and skipped (the same event, by its
identity), and a box for each event to choose which to add, with when it starts and
ends. **Import N Events** adds them.

- Up to 5 MB and 2,000 events per file; a file with no events is refused ("The calendar
  has no events."). A file too complex to read in 10 seconds, or that would grow past
  20 MB once split into events, is refused too; an event too large to import is left out
  and counted.
- Meetings are imported as your own events **without people**, so nobody is sent
  anything; the list says how many people an event had. An event that would still reach
  the mail server with people in it (for example hidden behind a lone carriage return) is
  not added: it is marked as not readable.
- Each event goes to the mail server under a name made from its identity, and only if
  nothing is there yet: an event already there (also one added by an earlier import whose
  answer was lost) is skipped, never added twice.
- When the mail server fails while importing, the import stops there: the dialog stays
  open, says how many were added and why it stopped, and **Import** tries the rest again.
- Imported events are ordinary events of that calendar on the mail server: change or
  delete them as usual (a deleted one goes to Recently Deleted). WeMailIt never removes an
  imported event for good. The events of a subscribed calendar are WeMailIt's copy of the
  site's: they follow the site, and a removed subscription's copy is forgotten after its
  30 days under Recently Deleted (the site still has them), by WeMailIt's own background
  refresh.
- A file read is kept by WeMailIt for 30 minutes (at most two per person), then forgotten;
  closing the dialog forgets it at once.

### Export A Calendar To A File

**…** on a calendar → **Export As Calendar File…** saves its events as one calendar file
(`.ics`) that other calendar programs can open. It is offered for your own calendars and
for calendars shared with you (read only: their **…** holds only Export). It is not
offered for subscribed calendars (the site already publishes its own file) and never
for Recently Deleted.

- **All Events** (every event, past and future) or **Only These Dates** (**From** and
  **To**, days in your calendar time zone, at most 10 years counting the last day). A
  repeating event comes whole, with all its days, when any of its days falls between the
  dates. An event whose days WeMailIt cannot all work out (a very long or unusual repeat
  rule, or one it could not read) is included rather than missed.
- The file is made from WeMailIt's copy of the calendar, as last synced (the dialog says
  when); nothing is asked of the mail server and nothing is changed. Each event is
  written exactly as the mail server stored it, inside one calendar, with each time zone
  once. WeMailIt's own bookkeeping lines (`X-WEMAILIT-…`) are left out. When two events
  define a time zone of the same name differently (Outlook calls many zones "Customized
  Time Zone"), the later one is renamed, for example "Customized Time Zone (2)", in that
  event only, so no event's time shifts. An event that cannot be read, or that holds
  something an event may not hold (such as a calendar inside it), is left out and the
  message says how many.
- The file is named after the calendar (`Work.ics`), with the dates when chosen
  (`Work 2026-01-01 to 2026-12-31.ics`).
- **The file holds everything in the events**: titles, places, notes, the people invited
  and their addresses, and meeting links. Anyone who has the file can read it; it is not
  protected. The dialog says so every time.
- Up to 16 MB of events per file (about 20,000 ordinary events). Above that, choose fewer
  dates and export the rest as a second file. Exports count with the calendar changes
  (60 a minute) and as a download. WeMailIt's own Import takes 5 MB per file, so a very
  large export goes back into WeMailIt only in parts.
- A calendar with no events (or no events between the dates) makes no file. When every
  event was left out because it could not be read, the dialog says so.
- On the server one calendar file is made at a time; when others are being made, wait a
  moment and export again.
- In the web client the browser downloads the file, and Export needs a connection. In
  the desktop app Windows' **Save** dialog asks where to save it (**Cancel** there keeps
  the Export dialog open); it works offline too, from the copy on the computer, and says
  when that was synced.
- A hidden calendar is not synced, so show it first to export it.

On a phone, Subscribe, Change Subscription, Import and Export are full-screen forms.
Export has a bar at the top, as the event editor does: **Cancel** at the left, the title
in the middle (a long calendar name ends in "…"), and **Export** at the right. Escape and
the phone's Back close it, like Cancel.

## Settings → Calendar

- **Reminders**: the reminder new events get (timed events: none, at the start, or 5
  minutes to 1 day before; all-day events: none, 09:00 the day before or 09:00 on the
  day). The notice in the window is always on. **Also Show System Notifications**
  shows the browser's (or the computer's) notifications too; only ticking it asks the
  browser for permission, and WeMailIt never asks by itself. **Play A Sound** plays a
  short tone.
- **Week And Hours**: the day the week starts on, the view the calendar opens in, the
  days of the Work Week view (the other days are shaded), your work hours (the hours
  outside them are shaded in Day, Work Week and Week), and the **Time Zone** the
  calendar shows its days and times in and new events are made in (by default **Follow
  This Browser** or **Follow This Computer**, which names the zone it follows).
- In the desktop app, ticking **Also Show System Notifications** asks the WeMailIt
  window for permission; if no notifications show, allow them for WeMailIt in the
  system settings.

Every change is saved at once. In the web client the settings belong to your WeMailIt
account; in the desktop app to this computer.

## Privacy

Your calendars are yours alone: nobody else on the WeMailIt server can see them, and a
Mail Account sign-in sees only the calendars of that mail account. Nothing in an event
makes WeMailIt fetch anything from the internet. WeMailIt's records of what you
added, changed, deleted or answered say which calendar and which answer, never the
title, the people, a comment or anything else of the event or the mail. The words of a
search are sent in the request itself, never in an address, and are not recorded. The
Scheduling Assistant's addresses are sent the same way, asked of your own mail server
only, and neither they nor the busy times are recorded.

The address of a subscribed calendar is kept by WeMailIt for you alone and is never shown
back in full: only its site (host) is shown. WeMailIt's records of subscribing, changing,
removing or putting back a subscription, and of importing a file, say which calendar and
how many events, never the address, the name, the file's name or anything in its events.
A refused subscription is recorded too, with why it was refused only. The name of an
imported file travels in a request header (`X-File-Name`), never in the request's address,
so it stays out of access logs. Exporting a calendar is recorded with which calendar, how
many events and whether dates were chosen, never the calendar's name or anything in its
events.

## Not Supported Yet

- Making a new event by dragging across empty time.
- Changing the people of one day of a repeating meeting on its own; answering for one
  day of a series you have (an answer is for the whole series); a mail about "this day
  and every day after it" (shown, nothing to do here); recording an answer from outside
  your mail server yourself.
- Answering as another address (alias) of your mailbox: WeMailIt knows none.
- Known limits of meetings: **Add To My Calendar Only** can still add a second copy
  when the first one is in another calendar, in a calendar hidden later, or was not
  stored here (nothing is ever sent for either copy). Putting back a meeting of yours
  whose main event you organize and whose changed day names another organizer counts
  nobody and does not ask first; WeMailIt never writes such a meeting, only another
  program or a delegate could.
- Counter proposals (an answer suggesting another time), delegating, and room or
  resource booking.
- In the Scheduling Assistant: optional people (everyone invited counts as required),
  busy times of people with another domain on the same Mailcow, and more than one day at
  a time.
- Exporting a subscribed calendar, several calendars into one file, or a file without
  people and notes.
- Subscribing with a user name and password, or to an address on another port or on a
  private network.
- Searching events further than two years back or ahead, or searching hidden calendars
  without showing them.
- Calendars with sample data and for single sign-on sessions.

Nothing here has met a real Mailcow (SOGo) server yet: reading and, since round two,
writing calendars, and since round three meetings and invitations, were tested only
against a fake server shaped like SOGo as Mailcow serves it (see
[Needs A Real SOGo Test](#needs-a-real-sogo-test)).
