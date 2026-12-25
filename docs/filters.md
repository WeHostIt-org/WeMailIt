# Filters

Filters are rules that sort new mail as your mail server delivers it: move it to a
folder, copy it, mark it read, flag it, delete it or forward it. This page describes
what Filters can do today, in the web client and in the desktop app.

## What A Rule Is

The rules are **kept on your mail server**, not in WeMailIt. The server carries them
out when a message arrives, so they keep working when WeMailIt is closed. WeMailIt
only shows and edits the list.

- A rule acts on new messages. Mail already in a folder is not changed, unless you
  choose [Apply To Mail Already Here](#apply-to-mail-already-here).
- Rules run from top to bottom, on each new message.
- Each account has its own rules. Choose the account at the top of the page.

Filters need the mail server's filter service (ManageSieve). Mailcow has it. See
[When Filters Are Not Available](#when-filters-are-not-available).

An out-of-office reply is kept in the same script and has its own page, Settings →
Vacation Reply; see [Vacation Reply](vacation-reply.md). It runs before your rules, so
every new message is considered for a reply even when a rule moves it.

## Opening Filters

Open **Settings**, then **Filters**. The page reads the rules from your mail server,
then shows them as a list. With no rules yet, it says so and offers **Add Rule**.

Each rule in the list shows an on/off switch, its name, a short summary in plain
words (for example "From contains billing@ → Move To Invoices") and **Edit**. The "…"
button opens Duplicate, Apply To Mail Already Here, Move Up, Move Down and Delete.

To reorder a rule, drag it by the handle at its left (with a mouse, a pen or a finger):
a line shows where it will go, and letting go saves the new order. To reorder with the
keyboard, focus the handle and press Alt+Up or Alt+Down. Both save the same way.

Every change to the list (turning a rule on or off, moving, duplicating, deleting) is
saved to the mail server at once. The line under the title says **Saving To** and then
**Saved On** your mail host. If a change cannot be saved, the list shows the rules as
they were and says why.

One save runs at a time. While it runs, Move Up and Move Down (and Alt+Up, Alt+Down,
and dragging) still work: the new order shows at once and is saved together, in one more save, right
after the one under way. If that save fails, those moves are taken back too. The other
list actions (the switches, Edit, Duplicate, Delete, Add Rule) are unavailable until the
save is done.

## Writing A Rule

Press **Add Rule**, or **Edit** on an existing rule.

- **Rule Name.** What you see in the list.
- **When A New Message Matches.** Choose **All Of These** or **Any Of These**, then add
  conditions.
- **Do This.** Add one or more actions.
- **Stop Processing More Rules.** See [Stop](#stop).
- **Mail Already Here.** Tick **Also Apply To Mail Already In Inbox** to go through
  Inbox once after saving. See [Apply To Mail Already Here](#apply-to-mail-already-here).
- **In Plain Words.** A sentence that says what the rule does, so you can check it
  before you save. **Show Sieve Code** shows, read-only and as plain text, what WeMailIt
  stores on the server for this rule (its own section of the script), as last saved. A
  new rule has none until it is saved.

Press **Save Rule** to save. Leaving the editor with unsaved changes asks whether to
discard them, whichever way you leave: **Cancel**, the **Settings · Filters** link, another
page in the Settings navigation, or **Back To Mail**. In the web client, closing or
reloading the browser tab asks too (with the browser's own question).

### Conditions

| Condition | What it checks |
|---|---|
| From | The sender's address. |
| To Or Cc | Any address in To or Cc. |
| Subject | The subject. |
| A Header | Another header, such as `List-Id`. You type the header's name. |
| Size | Is Larger Than or Is Smaller Than a number of KB or MB (1 to 999 999). |
| Has An Attachment | Only if the mail server can check for attachments (it offers the Sieve `mime` extension). Otherwise it is greyed out. Mail with only inline pictures may not count. |

Text conditions compare **Contains**, **Is**, **Begins With**, **Ends With** or
**Matches Pattern**, ignoring upper and lower case. In a pattern, `*` stands for any
text and `?` for one character. A rule needs at least one condition.

### Actions

| Action | What it does |
|---|---|
| Move To Folder | Puts the message in that folder instead of Inbox. A rule can move to one folder only. |
| Copy To Folder | Also puts a copy in that folder. |
| Mark Read | Marks the message read. |
| Flag | Flags the message. |
| Delete (Move To Trash) | Moves the message to your Trash folder. Nothing is deleted for good. A rule cannot both move and delete. |
| Forward To | Sends a copy to one full address. A copy always stays in your mailbox. A rule can forward to one address only, and not to one of your own accounts here (use Copy To Folder). |

A rule needs at least one action. If a folder a rule names has been removed, the list
marks the rule **Folder Missing**. Until you choose another folder, the mail server
puts those messages in Inbox.

### Stop

**Stop Processing More Rules** means: when this rule matches, do not look at the rules
below it. Use it for a rule like "move newsletters to Newsletters, and leave them
alone". A rule that stops is marked **Stops Other Rules** in the list.

### Order

Order matters. A rule higher in the list acts first. If it uses Stop, rules below it
never see the message. Move a rule up or down to change what happens.

### Limits

You can have up to 500 rules, each with up to 50 conditions and 50 actions, and up to
20 rules that forward mail and are switched on (fewer when the mail server allows fewer
forwards for one message). A rule name, the text to look for, a header name, a folder
name and an address each have a length limit; the editor shows an error under the field
that is too long or not valid.

## Apply To Mail Already Here

The mail server's rules only see new mail. **Apply To Mail Already Here** (in a rule's
"…" menu, or the editor's **Also Apply To Mail Already In Inbox** after **Save Rule**)
carries one rule out once, now, on the mail already in the account's **Inbox**:

1. WeMailIt first counts the messages in Inbox that match and says what it will do
   ("38 of 1,240 messages in Inbox match this rule…"). Nothing changes yet; **Cancel**
   is the default.
2. **Apply To N Messages** then moves them, marks them read or flags them, with the mail
   window's own actions, and says how many messages were changed. A rule that moves and
   marks read moves first, then marks the moved messages. If marking fails after the move,
   the dialog says how many were moved but not marked (nothing is reported as an error
   after mail was changed).

What to know:

- **Inbox only.** Other folders are not changed.
- **At most 1,000 messages at a time** (the mail window's limit for one change), the
  newest first. If more match, the dialog says so; apply again for the rest. Only the
  newest 50,000 messages WeMailIt has stored for Inbox are looked at.
- **Nothing is deleted for good.** Delete moves the messages to Trash.
- **Forward To is never applied to mail already here**, so old mail is never sent
  anywhere. Copy To Folder is not applied either. A rule that only forwards or copies
  cannot be applied (the menu item is greyed).
- WeMailIt checks the rule itself, on the messages it has downloaded and stored for
  Inbox (sync first for the newest). **A Header** conditions (such as `List-Id`) cannot be
  checked that way: such a rule is refused with **This Rule Cannot Be Checked On Mail
  Already Here**, and nothing changes. Has An Attachment uses what the mail list shows
  (the paper clip), which can differ a little from the mail server's own check.
- A rule whose folder no longer exists, or a Delete rule when the account has no Trash
  folder, is refused before anything changes (the dialog names the folder).
- **Long text and slow checks.** Each address or subject is compared by its first 1,000
  characters. Checking stops after 10 seconds; then nothing is changed and WeMailIt says
  it is busy (try again, or use a simpler rule). One count or apply runs per person at a
  time (a second one meanwhile is told to wait), and only a few at once on the whole
  server.
- **Web client.** Each apply that changes mail is written to the WeMailIt server's audit
  log (`mail.filter_applied`: the account, the kind of change and the counts; not the
  rule or folder names), and counts towards the same per-minute limit as the mail
  window's actions.

## Create Rule From This Message

In the mail window, open a message and choose **Create Rule From This Message…** in the
reading pane's **More** menu (on a phone, the reading screen's **More** sheet), or at the
end of a conversation's right-click menu. A short dialog is filled in from the newest
message from someone else in the conversation:

- **Rule Name** ("From …"), **Is From** the sender's address (ticked), **Has A Subject
  Containing** the subject (not ticked);
- **Move It To** a folder (you must choose one), and **Also Mark It Read**;
- **Also Move Such Messages Already In Inbox**: after saving, Apply To Mail Already Here
  counts them and asks before moving any.

**Create Rule** reads the account's rules again and saves the new rule **as the last
rule, switched on**, on top of exactly that version, so a change made meanwhile
elsewhere is never overwritten (the dialog says so, and you can try again). If the
account's filters are made elsewhere (read-only), the filter service cannot be reached,
or it refused the sign-in, the dialog says so and saves nothing. With several
conversations chosen, the menu item is greyed (**Works On One Message**). To write a
more detailed rule, use **Settings → Filters**.

## Forwarding

A rule that forwards mail sends a copy of your new mail to another address, and that
mail leaves your mail server. Because of that:

- WeMailIt asks you to confirm the address when you save a rule with a new or changed
  forwarding address, and when you switch on a rule that forwards. A copy of a rule
  (Duplicate) starts switched off, so switching it on asks too.
- In the web client, every forward that is created, changed, switched on or switched off
  is written to the WeMailIt server's audit log (`mail.filter_forward_added`, `mail.filter_forward_removed`),
  so an administrator can see when mail started or stopped leaving. The entry names the
  mailbox, because several people can open the same shared mailbox.
- Rules that forward are marked **Forwards Mail**, and a notice at the top of the list
  names each one and where it sends mail.
- A forward you did not set up is a sign that someone else has your password. Turn
  it off and change your mail password.

### Too Many Forwards For One Message

A mail server forwards one message only a limited number of times (the page names the limit). If you
switch on more forwarding rules than that, the save is refused and nothing changes on
the server. If the rules on the server already have more (saved before WeMailIt checked
this, or by another WeMailIt), a notice says **Too Many Forwards For One Message**: a
message that matches more of them than the limit is left in Inbox with none of the rules
applied. Turn off some forwarding rules, or use Stop.

## Rules Made Elsewhere

Your mail server runs one filter script at a time, the active one. If the active script
was **not made by WeMailIt**, for example in SOGo or Roundcube, by hand, or by a
newer or older WeMailIt than this one, the page shows it under **Rules Made Elsewhere**,
marked **Read Only**.

This is the rule: **WeMailIt only shows them. It does not edit, replace, merge or
import them.** You cannot add rules while the active script was made elsewhere. Change
them where they were made. **Show Script Text** shows the script as it is on the server
(if it is small enough), and the page says why WeMailIt cannot edit it. A script
that seems to forward mail is listed in the forwarding notice too.

The same goes for a script WeMailIt made if someone later changed it by hand or with
another program, or that was saved in a format this WeMailIt cannot read: it is shown
read-only from then on, and the page says which of these it is.

If the server has other scripts that are not active, a table lists them (WeMailIt's own
`wemailit-previous` alone does not count, and in the table it is marked **Previous
Version (Kept By WeMailIt)**). Only the active script runs. WeMailIt makes its own script
`wemailit` the active one only when no script is active, or when `wemailit` already is.
It never deletes a script, and it never switches off or replaces a script another
program made active: such a script is shown read-only.

## The Previous Script

WeMailIt keeps its rules in a script named `wemailit` on your mail server. When you
save and `wemailit` already holds rules, the version before is first kept as a script
named `wemailit-previous`, replacing the one before that. So you can always get back
the last version, for example in SOGo or a Sieve editor.

- WeMailIt never deletes any script, ever.
- A script named `wemailit-previous` that WeMailIt did not make is never replaced. The
  save stops with **Another Script Is In The Way**. Ask your mail administrator to
  rename or remove it.
- Saving rules exactly as they are writes nothing, so the previous version is not
  pushed out by a save that changes nothing.
- When WeMailIt first saves rules and no script is active, `wemailit` is made the
  active script. When another program's script is active, the rules are read-only and
  WeMailIt saves nothing.

## Changed Elsewhere

WeMailIt saves the whole list on top of the version it loaded. If the filter script on
the server has changed since (in SOGo, in Mailcow, or in WeMailIt on another
computer), nothing is saved and the page says **The Rules Changed On The Server While
You Were Editing**. Press **Load The New Version**: the page reads the rules again, and
a rule you were editing stays open for you to save again.

If the script was replaced by another program while you were looking, you see **These
Rules Are Now Made Elsewhere** and nothing is saved.

## When Filters Are Not Available

Filters need the filter service (ManageSieve) of your mail server. If it is not there,
the page says **Filters Are Not Available On This Server** and names the host and
port 4190. **Your mail is not affected**: reading, syncing and sending carry on. This
happens when:

- the mail server has no filter service, or port 4190 is closed to WeMailIt;
- the service does not offer an encrypted connection (WeMailIt never signs in without
  one); or
- the WeMailIt server (web) or your computer (desktop) cannot reach port 4190 on your
  mail host. See [Install](install.md#filters-and-port-4190).

WeMailIt connects only to the account's filter server: by default the mail host of the
account itself (its IMAP host), on port 4190. Press **Try Again** after the service is
switched on.

**Another filter host or port.** Some servers run the filter service on another host or
port.

- **Desktop app.** Set it per account in **Settings → Accounts → Server Settings**, under
  **Filters (ManageSieve)** (the **Server Settings** button on this page opens it). Leave
  the host empty for the IMAP host on 4190. The same rules apply as for a mail server
  you enter (the connection rules here, STARTTLS and the certificate check). A new host
  asks you to confirm it first, in the app's own dialog, because your saved mail
  password will be sent there. Saving it contacts nothing; the downloaded mail and the
  saved password are kept (as for a new IMAP host in Server Settings). Changing the
  account's **IMAP host** in Server Settings sets the filter server back to the default
  (the new IMAP host on 4190); the confirmation for the new host says so.
- **Web client.** People cannot set it; the administrator sets **Sieve Host** for the
  Mail Server (Admin → Mail Server). See
  [Install](install.md#filters-and-port-4190).

If the mail server does not answer within 20 seconds while the page reads the rules, the
page says **Could Not Reach** your mail host and offers **Try Again**. An answer that
arrives later is ignored.

Two more states have their own pages:

- **The Mail Server Refused The Sign-In For Filters.** The server did not accept your
  password for the filter service although mail works with it. On Mailcow, Sieve access
  may be switched off for the mailbox, or you signed in with an app password that does
  not allow Sieve. Your mail administrator can change either. In the desktop app,
  **Change Password** opens the same Change Password dialog as Settings → Accounts, and the
  filters are read again once the new password is saved.
- **Filters Need Your Mail Account.** Filters use your mail account's password. A
  recovery sign-in, or a single sign-on session of someone who has not linked a mailbox
  (Settings → Mail Accounts), cannot open mail, so it cannot read
  or change filters either. With a WeMailIt password, sign in with it and add your mailbox
  there; otherwise ask your administrator for help.

Other messages you may see when saving: **The Mail Server Cannot Run This Rule** (it
lacks a Sieve feature the rule needs, named in the message), **The Mail Server Did Not
Accept This Rule**, and **There Is Not Enough Room On The Mail Server**. Nothing was
changed on the server in any of these cases. WeMailIt never shows the mail server's own
error text.

## Not Supported Yet

- Rules made elsewhere cannot be edited, replaced, imported or merged; they are only
  shown.
- A WeMailIt section inside another program's script is shown read-only, like the rest
  of that script.
- **View Script** for each script in the scripts table (only the active script's text
  can be shown), and **Show What Changed**.
- Show Sieve Code shows the code as last saved, not a live preview while you edit.
- Apply To Mail Already Here for folders other than Inbox (**Choose Another Folder**),
  for A Header conditions, and for Copy To Folder. Forward To is never applied to old
  mail, by design.
- Create Rule From This Message: a List-Id condition, the number of matching messages
  in its tick box, and **Open Full Editor** with the rule filled in.
- The mail server's own reply text when it refuses a save, and **Copy Message** for it;
  WeMailIt shows its own explanation instead.
- A filter host and port each person sets in the web client (the administrator's Sieve
  Host is used).
- Asking for the mail password again before saving a rule that forwards.
- **Change Password** for the filter service in the web client (the web client signs in
  with the mail password; sign out and in again to use another one).
