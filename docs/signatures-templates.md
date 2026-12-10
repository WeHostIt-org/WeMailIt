# Signatures And Templates

A **signature** is the text that goes under your messages. A **template** is text you
send often, ready to put into a message, with an optional subject and files. Both are
kept by WeMailIt itself: never as drafts and never in a folder on your mail server.

## Where they are kept

- **Web client:** on the WeMailIt server (in its PostgreSQL database), for your web
  sign-in only.
- **Desktop app:** on this computer. A desktop app linked to a WeMailIt server keeps its
  own signatures and templates; they are not copied between the two.

## Settings → Signatures

- **Your Signatures:** New Signature, Edit, and in the row's More Actions menu
  Duplicate and Remove. Each row says where the signature is used.
- **Which Signature Goes Where:** for every mail account, one signature for **New
  Messages** and one for **Replies And Forwards** (or No Signature). A change is saved
  at once.
- **Put "-- " Above My Signature** (on unless you turn it off): the usual separator,
  in the plain text version of a message only.
- **The editor:** a name only you see, **Formatted** or **Plain Text Only**, and the
  text with the composer's formatting bar. A formatted signature can hold up to 3
  pictures, 512 KB together (PNG, JPEG, GIF or WebP). They are kept inside the
  signature and sent inside each message; nothing is ever loaded from the internet,
  and location and camera details are removed when it is saved. **What Recipients Get**
  shows both versions. Leaving with unsaved changes asks first.
- What WeMailIt cannot keep is removed when the signature is saved (formatting outside
  the composer's, pictures from the internet, scripts), and the page says so.

Limits: 50 signatures, names up to 60 characters (each name once), 10,000 characters of
text.

## Settings → Templates

- **Your Templates:** New Template, Edit and Remove; a search box from 8 templates on.
- **The editor:** Name, **For** (All Accounts, or one account: then the template is
  offered only when writing from it), **Subject (Optional)** (used only when the
  message has no subject yet), the text with **Insert Placeholder**, and **Files**.
- **Placeholders:** First Name and Full Name (from the first person in To), My Name
  (your account's name) and Today. They are filled when the template goes into a
  message. One that cannot be filled stays in the text as `[First Name]`, and Send asks
  before sending it.

Limits: 200 templates, names up to 80 characters, 50,000 characters of text, 5 files
and 10 MB per template, 100 MB of template files per person.

## Recently Removed

A removed signature or template stays in **Recently Removed** for 30 days, with its
pictures and files, and can be restored (an account that used a restored signature
uses it again). After 30 days it is forgotten.

## In the composer

- **Signature:** a new message gets the account's default (New Messages, or Replies
  And Forwards for a reply or forward). It is shown under your text and above the
  quoted message, and you can change it in this message only; later changes in
  Settings do not change open messages or drafts. The **Signature** menu changes it;
  after you changed it, choosing another asks first. A message with only its signature
  counts as empty.
- **Changing From:** a signature you did not change follows the new account's default,
  with Undo. One you changed stays, and a note offers the new account's default.
- **Templates:** pick one from the menu. An empty message is filled at once; a message
  with your own text asks **Insert At Cursor** or **Replace My Text** (neither touches
  the signature, the recipients or the quoted message). The template's files are
  attached. Undo takes the whole insert back. In a plain text message a formatted
  template goes in as plain text and its pictures become attachments.
- **Save This Message As A Template…** saves the text and, if you tick them, the
  subject (without Re: and Fwd:) and the attached files. The recipients, the quoted
  message and the signature are never saved.
- **Edit Signatures…** and **Manage Templates…** open Settings; the message stays open
  as a draft.
- On a phone both menus are in the composer's More menu.

## Not supported yet

- Signatures and templates are not shared between the web client and a desktop app,
  or between two desktop apps.
- Placeholders are plain words in brackets in the editor, not separate marked chips.
