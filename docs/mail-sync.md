# Mail Sync

This page describes what WeMailIt's mail engine can do with your mailbox today. The
engine is not yet connected to the desktop app or the web client, so none of this is
visible in the interface yet.

## What It Does

- **Connects securely.** WeMailIt connects to your IMAP server with TLS (port 993) or
  STARTTLS (port 143). It checks the server's certificate against your system's trusted
  certificates and refuses unencrypted connections. If a server on port 143 does not
  offer STARTTLS, WeMailIt refuses to connect rather than send your password in clear
  text.
- **Signs in** with your email address (or a separate login name) and password.
- **Finds your folders**, including which one is Sent, Drafts, Trash, Junk and Archive.
  Mailcow tells clients this directly. For other servers WeMailIt guesses from common
  folder names (for example "Sent Items" or "Papierkorb").
- **Keeps a local copy** of each folder's message list: sender, recipients, subject,
  date, flags (read, flagged, answered, draft), size, whether there are attachments,
  and a short preview of the text. Full messages are downloaded only when you open
  them, and are then kept locally.
- **Stays up to date efficiently.** Each sync downloads only new messages and the
  changes since the last sync: messages read or flagged elsewhere, and messages deleted
  elsewhere. On Mailcow (Dovecot) this uses the CONDSTORE and QRESYNC extensions, so a
  sync of an unchanged folder costs almost nothing. Servers without them still work;
  WeMailIt then checks the flags of all messages in the folder on each sync.
- **Groups messages into conversations**, also across folders: your reply in *Sent*
  appears in the same conversation as the message in *Inbox*. Conversations are found
  from the reply information mail programs add to messages, and only when the
  subject matches too (ignoring "Re:", "AW:", "Fwd:" and mailing list tags). Replies
  without that information are matched by subject, but only if the sender already
  takes part in the conversation.
- **Keeps Junk and Trash separate.** Messages in *Junk* and in *Trash* are grouped
  into their own conversations and never appear inside a conversation of another
  folder, and the other way round. A spam or phishing message that pretends to be a
  reply to one of your real conversations stays in *Junk*. A message you delete
  therefore starts a separate conversation in *Trash*.
- **Reads all common message formats**: plain text and HTML, international character
  sets, encoded subjects and file names, and lists attachments.
- **Opening a message does not mark it as read** on the server.

## Protection Against Broken or Hostile Servers

WeMailIt treats what a mail server sends as untrusted, so a broken or malicious
server cannot crash it, fill its memory or make it lose mail:

- **Very large or malformed responses are rejected.** A single opened message may be
  up to 256 MB; everything else the server sends is limited much more tightly. When
  the server sends something WeMailIt cannot read, the sync of that folder fails with
  an error and is retried on the next sync. Nothing is skipped and nothing is deleted
  locally because of it.
- **Deeply nested messages are still synced.** If the structure of a message is
  nested too deeply to read safely (some spam is built that way), WeMailIt stores the
  message without its attachment information instead of failing.
- **A server that stops answering is cut off.** Each request to the server has a
  time limit, so a stalled or extremely slow server cannot block your account.
  Downloads of large messages are allowed as long as data keeps arriving at a
  reasonable speed (about 32 KB per second or more).
- **A folder is never emptied by mistake.** If the server claims a folder has
  messages but cannot list any of them, WeMailIt keeps its local copy and reports
  an error instead.
- **Very long reply chains are shortened.** For threading, WeMailIt remembers the
  first message and the latest 50 messages a message refers to.

## Your Password

Passwords are never written to the local mail store, to logs or to error messages. For
now they are kept only in memory while WeMailIt runs; storing them in your system's
keychain (desktop) or encrypted on the server (web) comes later.

## Not Supported Yet

- Showing any of this in the app or web client.
- Sending mail: see [Sending mail](sending.md) (engine only, too).
- Push notifications for new mail (IMAP IDLE). Mail arrives when a sync runs.
- Searching.
- Changing anything on the server: marking as read, flagging, moving or deleting.
- Downloading attachment contents (the list of attachments is available).
- Sign-in with OAuth (for example Google or Microsoft 365 accounts that require it).
- Very large mailboxes are synced completely on the first run, with no limit on how
  far back WeMailIt goes. This works but can take a while for tens of thousands of
  messages.
- Conversations are not split again if messages are deleted.
- A conversation whose subject changes part-way (someone edits the subject of a
  reply) continues as a new conversation.
