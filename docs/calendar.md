# Calendar

WeMailIt shows the calendars on your Mailcow server (SOGo, CalDAV): your own and the
ones shared with you. This is **round one, "Look At Your Calendars"**: WeMailIt reads
your calendars and never changes them. Calendar works in the web client (after a
WeMailIt or Mail Account sign-in) and in the desktop app. Sample data and single
sign-on sessions have no calendars.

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
- **The grid**: the hours of the day, with the working hours (08:00 to 18:00) light
  and the rest and weekends shaded; it opens scrolled to 07:30. All-day events and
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

Times are shown in your device's time zone. An event made in another zone shows its
own times too, for example "15:00–16:00 (14:00–15:00 Europe/London)".

### Keys

Inside the calendar: **T** goes to today, **Alt+Left** and **Alt+Right** go back and
forward, and **1** to **5** choose Day, Work Week, Week, Month and Agenda. The arrow
keys move between events (Up and Down within a day, Left and Right to the next day
with events); in Month they move between days, and Enter opens the day. Enter opens
an event's details; Escape closes them and goes back to the event.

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

| What you see | What it means |
|---|---|
| **Find Your Calendars** | Calendars were not looked for yet. **Find Calendars** looks. |
| **Looking For Calendars…** | The first sync is running. |
| **No Calendars Found** | Your mail server answered, but no calendar service was found. **What Was Tried** lists the addresses asked. |
| **The Mail Server Refused The Sign-In For Calendars** | The mail password was not accepted for calendars, although mail works with it. In Mailcow an app password allows only the services ticked for it: tick DAV, or use one that has it. |
| **The Calendar Service Cannot Be Reached** | The calendar service did not answer; your calendars as last synced are still shown, with the time, and **Try Again**. |
| **Offline** | Your device has no connection. The days already loaded stay; other days load when the connection is back. |
| **Cannot Load The Events** | The events could not be loaded. This is never shown as an empty calendar; **Try Again** asks again. |
| **Calendars Need Your Mail Account** | This sign-in (single sign-on, or the administrator recovery sign-in) cannot open mail, so it has no calendars. |

### On A Phone

The calendar opens on **Agenda**. The chips under the top bar switch between
**Agenda**, **Day** and **Month**. **Day** has a strip of the week's days, buttons for
the previous and next day, and you can swipe left or right. **Month** shows the month
with dots on the days with events, and the chosen day's events below. An event's
details fill the screen, with **Back**.

## Privacy

Your calendars are yours alone: nobody else on the WeMailIt server can see them, and a
Mail Account sign-in sees only the calendars of that mail account. Nothing in an event
makes WeMailIt fetch anything from the internet.

## Not Supported Yet

- **New Event**, editing and deleting events (round two).
- Answering invitations (**Accept**, **Tentative**, **Decline**) and invitations in
  mail (round two).
- **Remove From Calendar** for cancelled events.
- Reminders and Settings → Calendar (week start, working hours, default view).
- **Copy To My Calendar** for events of shared calendars.
- **Subscribe To A Calendar** (web calendar addresses).
- Searching events.
- Conflicts when an event was changed elsewhere ("Changed Elsewhere").
- Calendars with sample data and for single sign-on sessions.

Nothing here has met a real Mailcow (SOGo) server yet: it was tested against a fake
server shaped like SOGo as Mailcow serves it.
