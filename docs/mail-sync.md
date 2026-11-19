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
  from the reply information mail programs add to messages. Replies without that
  information are matched by subject ("Re: …", "AW: …", "Fwd: …").
- **Reads all common message formats**: plain text and HTML, international character
  sets, encoded subjects and file names, and lists attachments.
- **Opening a message does not mark it as read** on the server.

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
