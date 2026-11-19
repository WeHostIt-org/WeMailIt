# The Mail Window

> **Sample data only.** WeMailIt cannot connect to a mail server yet. Until mail sync
> lands, the mail window shows a built-in, fictional sample mailbox so you can see how
> the window works. Nothing in it is real mail, and nothing you do changes a mailbox.
> The status bar and the top bar both say **Sample Data** while this is the case.

## Layout

From left to right:

| Area | What it shows |
|---|---|
| Module rail | Mail, Calendar, Contacts, Tasks, Notes and, at the bottom, Settings. Only Mail is built; the others show a "Not Available Yet" page. |
| Top bar | New Message, search, sync status, density, theme and your account. |
| Folder pane | All Inboxes and Flagged across accounts, then each account's folders, then tags. Mailcow accounts also show **Quarantine**: messages the Mailcow spam filter is holding. Click an account address to collapse or expand its folders. |
| Message list | Conversations in the chosen folder, grouped by date (Today, Yesterday, Earlier This Week, Last Week, then by month). A coloured stripe on the left of each row shows which account it belongs to. Filter with **All**, **Unread**, **Flagged** and **Files** (has attachments); switch between newest and oldest first with the sort button. |
| Reading pane | The open conversation: its messages, attachments and a quick reply box. Click a message header to expand or collapse it. The two newest messages start expanded. |
| Contact sidebar | The main person in the conversation: details, upcoming events with them and recent conversations. Collapse it with the panel button at its top; it starts collapsed in windows narrower than 1280 pixels. |
| Status bar | Connection and storage, how many conversations are listed and the engine version. |

## What Works Today

You can browse folders and tags, filter and sort the list, open conversations, expand
and collapse messages, collapse the contact sidebar, and change the theme and density.

Everything else is visible but **not available yet**: New Message, search, Reply, Reply
All, Forward, Archive, Delete, Tag, Flag, attachments, the quick reply box, contact
actions, and reviewing quarantined messages. In the desktop app the account button is
not available yet either; in the web client it opens a menu with your name, email
address and **Sign Out** (see [Signing In](signing-in.md)). These controls are marked
as unavailable for assistive technology and show "Not Available Yet" when you point at
them or move the keyboard focus to them. Pressing them does nothing.

## Theme and Density

- **Theme**: the sun, moon or screen button in the top bar opens a menu with **Follow
  System**, **Light** and **Dark**. Follow System (the default) matches your operating
  system's light or dark setting and changes with it.
- **Density**: **Comfortable** shows avatars and a preview line for each conversation.
  **Compact** fits more on screen: two-line rows without avatars or previews, and tighter
  spacing everywhere.

WeMailIt remembers both choices on this computer and browser. If the browser blocks site
storage (for example in a private window), the choice applies until you close the window.

## Keyboard Shortcuts

| Keys | Action |
|---|---|
| Tab, Shift+Tab | Move between areas and controls. The focused control always shows a cyan outline. |
| Down Arrow or J | Move to the next conversation in the list |
| Up Arrow or K | Move to the previous conversation |
| Home, End | Move to the first or last conversation |
| Enter or Space | Open the focused conversation in the reading pane |
| Ctrl+1 to Ctrl+5 | Switch to Mail, Calendar, Contacts, Tasks or Notes |
| Ctrl+K | Go to search (search is not available yet) |
| Escape | Close the theme menu |
| Up/Down Arrow in the theme menu | Choose a theme option; Enter selects it |

In a web browser some Ctrl shortcuts (such as Ctrl+1) may switch browser tabs instead;
they work in the desktop app.

The message list is a single Tab stop: Tab moves into it at the open (or last focused)
conversation, and the arrow keys move within it. Moving the focus does not open a
conversation; Enter does.
