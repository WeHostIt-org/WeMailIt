# Sending Mail

This page describes what WeMailIt's mail engine can do when sending mail today. Like
[mail sync](mail-sync.md), sending is not yet connected to the desktop app or the web
client, so there is no compose window yet.

## What It Does

- **Sends through your mail server.** WeMailIt hands messages to your server's
  submission service, the same way other mail programs do. For Mailcow that is port
  587 with STARTTLS (the default) or port 465 with TLS.
- **Connects securely.** It checks the server's certificate against your system's
  trusted certificates and never sends your password over an unencrypted connection.
  If the server on port 587 does not offer STARTTLS, or refuses it, WeMailIt stops
  before signing in instead of falling back to an unencrypted connection.
- **Signs in** with the same login name and password as for reading mail (Mailcow uses
  one password for both). A separate sending password can be set if your server needs
  one.
- **Writes standard messages**: plain text, optionally with an HTML version, and any
  number of attachments. Subjects, names and file names in any language work, and
  messages display correctly in other mail programs.
- **Keeps Bcc private.** Blind-copy recipients get the message but do not appear in
  it. Your own copy in *Sent* lists them, so you can see who you sent it to.
- **Threads replies.** A reply carries the information that lets your and your
  recipients' mail programs show it in the same conversation as the original. Forwards
  are linked to the original too.
- **Saves a copy in your Sent folder.** Mailcow does not do this by itself, so
  WeMailIt stores the message in *Sent*, marked as read, and it appears in the
  conversation. WeMailIt reports that the message was sent as soon as the server
  accepted it; the copy in *Sent* is saved right after, in the background (if a sync
  of the account is running, after it), and its result is reported separately.
- **Checks limits before sending.** By default a message may have at most 100
  recipients and 50 attachments of up to 20 MB each, and be at most 25 MB in total.
  A message over these limits is refused before anything is sent.
- **Tells you exactly what happened:**
  - which recipients the server accepted and which it refused, with the server's
    reason, shortened to 100 characters (for example an address that does not
    exist). If some recipients are
    refused, the message still goes to the others;
  - if *every* recipient is refused, nothing is sent;
  - if the message was sent but the copy in *Sent* could not be saved, WeMailIt says
    so separately. The message is not sent again;
  - if the connection breaks right after the message was handed over, WeMailIt cannot
    know whether the server got it, and says so instead of guessing, so you can check
    before sending it again;
  - if the message is larger than the server allows, it is not sent.
- **Addresses with non-Latin characters** (for example `jürgen@bücher.example`) work
  when the server supports them (Mailcow does).
- **Pressing Send twice sends once.** The app can give each message a key when you
  press Send; if the same message is sent again with that key within 24 hours (for
  example after a lost connection to the WeMailIt server), WeMailIt reports the
  first result instead of sending it again.
- **Closing the window does not cut off a send.** Once WeMailIt has started handing
  the message to your server, it finishes and remembers the result, even if the app
  or browser tab that asked for it goes away.
- **On a shared WeMailIt server** the same protections as for
  [mail sync](mail-sync.md#on-a-shared-wemailit-server) apply: only your own accounts
  can send, a reply can only refer to your own messages, and the sending server must
  be a public mail server unless the administrator allows it.

## Your Password

The same rules as for reading mail apply: passwords are never written to the local mail
store, to logs or to error messages.

## Not Supported Yet

- A compose window in the app or web client.
- Drafts saved on the server, and editing a message over several sessions.
- An outbox: sending while offline, or retrying later automatically. If sending fails,
  you try again yourself.
- Marking the original message as answered or forwarded after you reply or forward.
- Attaching the original message automatically when forwarding.
- Encryption and signatures (PGP, S/MIME).
- Sign-in with OAuth (for example Google or Microsoft 365 accounts that require it).
- Inline images referenced from the HTML (`cid:` images); images can be attached as
  files.
- Read receipts and delivery status notifications.
