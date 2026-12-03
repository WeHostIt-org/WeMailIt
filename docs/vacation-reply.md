# Vacation Reply

A vacation reply (an out-of-office reply) answers new mail while you are away. It is
kept **on your mail server**, in the same filter script as your [Filters](filters.md),
so it keeps answering when WeMailIt is closed. This page describes it in the web client
and in the desktop app.

## Opening It

Open **Settings**, then **Vacation Reply**. With more than one mail account, choose the
account at the top of the page: each account has its own reply. While a reply is on,
the menu entry shows **On**; when its last day has passed but it was never turned off,
it shows **Ended**.

The page has one **Save** button for everything on it. Nothing is sent to the mail
server until you press it. Leaving the page (or choosing another account) with changes
not saved asks whether to discard them.

## What You Can Set

- **The switch** turns the reply on or off. Turning it off **keeps your subject and
  message** on the server, so turning it on again later needs no retyping. Nothing is
  ever answered while it is off.
- **Only Between These Dates.** Choose a **First Day** and a **Last Day**. They are whole
  days in one time zone, named on the page. A new reply uses the time zone of your
  computer or browser. Once saved, the reply keeps that time zone, even when you open
  it on a device set to another one; the page then names both. (WeMailIt sends no time
  zone when it saves a reply that already has one, so the server keeps the one it
  stored.) If the stored time zone is one this version of WeMailIt does not know, the
  page says **The Time Zone Of These Days Is Not Known Here**. The days are kept as
  saved, and you can still change the text or turn the reply off. Days you choose anew
  are saved in your own time zone, and the page says so. Without dates the reply
  answers from the moment you save until you turn it off. If your mail server cannot
  check dates, the date fields are turned off and the page says **This Mail Server
  Cannot Check Dates**.
- **Subject**, at most 150 characters. A new reply starts with "Out Of Office"; with
  dates chosen, WeMailIt suggests "Away Until" and the day after your last day.
- **Message**, plain text only, at most 4,000 characters. The counter beside the
  **Message** label shows how many you have typed, for example "182 Of 4,000
  Characters", and how many are too many when you go over.
- **Reply At Most Once Every … Days To The Same Sender**, from 1 to 30 days (7 when you
  choose nothing). Someone who writes to you three times in a day gets one reply.
- **Answer Mail Sent To**: your account's address. It is always answered and cannot be
  turned off.

Tabs and other control characters are refused in the subject, and line breaks are
allowed only in the message. The dates are checked only while the switch is on: a reply
that is off can be saved with one day missing (that day is not kept) or with the days
the wrong way round. When something needs attention, a list at the top of the page names
every problem at once and links to its field.

## Who Is Never Answered

The reply never answers:

- mailing lists and newsletters (messages with `List-Id` or `List-Unsubscribe`, or
  `Precedence: bulk`, `list` or `junk`);
- automatic messages (`Auto-Submitted` other than `no`), and senders such as
  `no-reply`, `noreply`, `do-not-reply`, `donotreply` and `mailer-daemon`;
- mail marked as spam by the mail server.

The mail server also skips what the vacation standard says it must (for example mail
not addressed to you, and its own bounce messages). **Details** on the page shows which
check is the server's and which WeMailIt adds.

## While It Is On

- The mail window shows a bar across the top of the message list and the reading pane:
  **Vacation Reply Is On**, with the dates and **Edit** and **Turn Off**. On a phone it
  sits above the list, with **Turn Off** and then **Edit**. The bar cannot be closed
  while the reply is on, so you do not forget it. **Edit** opens Settings → Vacation
  Reply for that account.
- The status bar at the bottom says **Vacation Reply On** (or **Vacation Reply On For 2
  Accounts**), and **Vacation Reply Ended** after the last day.
- **Turn Off** in the bar saves at once (the text is kept). A note offers **Undo** for 10
  seconds, which turns the reply on again as it was; the keyboard focus moves to
  **Undo**, and after Undo back to **Turn Off**. If the reply was changed somewhere else
  in the meantime, WeMailIt reads it again first. When it is still the reply the bar
  showed, it is turned off anyway; when it is not, the note says so and the bar shows
  the reply as it is now.
- After your last day the server stops answering by itself. The bar then says
  **Vacation Reply Has Ended** and offers **Turn Off**; WeMailIt never changes anything
  on the server without you asking. The bar, the status bar and the page follow the
  days as they pass: at midnight in the reply's time zone the words change by
  themselves.
- WeMailIt reads each account's reply when the mail window opens and again every 15
  minutes. A change saved in Settings shows at once.
- If WeMailIt cannot check the reply (the mail server does not answer, or it was asked
  too often), the bar says **Vacation Reply Could Not Be Checked** with **Retry**, and the
  status bar says **Vacation Reply Not Checked**. WeMailIt tries again by itself after a
  minute, then less and less often. The reply may still be on: the mail server keeps
  sending it whatever WeMailIt shows.

## A Reply Made Elsewhere

When your filter script was made by another program (for example SOGo's own vacation
settings, or a script written by hand), WeMailIt shows what it can read of that reply
read only, marked **Read Only** and **On**, with **Show Script Text**, and does not change
it. Change it where it was made. The bar in the mail window then says **A Vacation Reply
Is Set Elsewhere**, with **Show** in place of **Turn Off**.

## When Something Goes Wrong

Saving changes nothing on the server when:

- the script on the server changed after the page loaded it (in WeMailIt somewhere else
  or in another program): the page says so, and **Load The New Version** reads it again
  while what you typed stays in the form, so you can save it on top;
- the mail server refuses the script, has no room left, or lacks the vacation feature:
  the page names the reason. A server without the vacation feature shows **This Mail
  Server Cannot Send Vacation Replies**, with **Try Again** and **Back To Mail**;
- the filter service cannot be reached, or the sign-in for it is refused. The states
  are the same as for Filters; see
  [When Filters Are Not Available](filters.md#when-filters-are-not-available).

A recovery sign-in, or a single sign-on session of someone who has not linked a mailbox
(Settings → Mail Accounts), cannot open mail, so it cannot read
or change the vacation reply either: **Vacation Reply Needs Your Mail Account**.
**Sign In With Mail Account** signs you out, so you can sign in again with your mail
account (Mailbox Login); **Back To Mail** leaves Settings.

## Not Supported Yet

- Other addresses of the account (aliases): only the account's own address is
  answered.
- Formatted (HTML) replies and attachments.
- A different reply for people inside your organisation.
- Editing a reply made in another program, or **Open In SOGo**.
- **Show Sieve Code** shows the code as last saved, not a live preview while you edit.
