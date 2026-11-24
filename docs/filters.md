# Filters

Filters are rules that sort new mail as your mail server delivers it: move it to a
folder, copy it, mark it read, flag it, delete it or forward it. This page describes
what Filters can do today, in the web client and in the desktop app.

## What A Rule Is

The rules are **kept on your mail server**, not in WeMailIt. The server carries them
out when a message arrives, so they keep working when WeMailIt is closed. WeMailIt
only shows and edits the list.

- A rule does nothing to mail that is already in a folder. It acts on new messages.
- Rules run from top to bottom, on each new message.
- Each account has its own rules. Choose the account at the top of the page.

Filters need the mail server's filter service (ManageSieve). Mailcow has it. See
[When Filters Are Not Available](#when-filters-are-not-available).

## Opening Filters

Open **Settings**, then **Filters**. The page reads the rules from your mail server,
then shows them as a list. With no rules yet, it says so and offers **Add Rule**.

Each rule in the list shows an on/off switch, its name, a short summary in plain
words (for example "From contains billing@ → Move To Invoices") and **Edit**. The "…"
button opens Duplicate, Move Up, Move Down and Delete. To reorder with the keyboard,
focus the handle at the left of the rule and press Alt+Up or Alt+Down.

Every change to the list (turning a rule on or off, moving, duplicating, deleting) is
saved to the mail server at once. The line under the title says **Saving To** and then
**Saved On** your mail host. If a change cannot be saved, the list shows the rules as
they were and says why.

One save runs at a time. While it runs, Move Up and Move Down (and Alt+Up, Alt+Down)
still work: the new order shows at once and is saved together, in one more save, right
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
- **In Plain Words.** A sentence that says what the rule does, so you can check it
  before you save.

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

## Forwarding

A rule that forwards mail sends a copy of your new mail to another address, and that
mail leaves your mail server. Because of that:

- WeMailIt asks you to confirm the address when you save a rule with a new or changed
  forwarding address, and when you switch on a rule that forwards. A copy of a rule
  (Duplicate) starts switched off, so switching it on asks too.
- In the web client, every forward that is created, changed, switched on or switched off
  is written to the WeMailIt server's audit log (`mail.filter_forward_added`, `mail.filter_forward_removed`),
  so an administrator can see when mail started or stopped leaving.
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

WeMailIt connects only to the mail host of the account itself, on port 4190. Press
**Try Again** after the service is switched on.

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
  recovery sign-in or a single sign-on session cannot open mail yet, so it cannot read
  or change filters either. Sign in with your mail account (Mailbox Login) instead.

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
  can be shown), **Show What Changed**, and **Show Sieve Code** for WeMailIt's own rules.
- **Create Rule From This Message**.
- **Apply To Mail Already Here** (filtering mail that is already in a folder).
- Vacation (out-of-office) replies.
- Dragging rules to reorder them (use the menu or Alt+Up and Alt+Down).
- The mail server's own reply text when it refuses a save, and **Copy Message** for it;
  WeMailIt shows its own explanation instead.
- A setting for the filter service's host and port: WeMailIt always uses the account's
  incoming mail host on port 4190. There is no filter line in Server Settings.
- Asking for the mail password again before saving a rule that forwards.
- **Change Password** for the filter service in the web client (the web client signs in
  with the mail password; sign out and in again to use another one).
