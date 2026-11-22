# Sending Mail

This page describes what happens when WeMailIt sends mail. In the web client you write
messages in the composer (see [The Mail Window](mail-window.md#writing-and-sending));
the WeMailIt server sends them with the mail engine described here. The desktop app
sends with the same engine on your computer.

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
- **Never drops the quote silently.** A reply or forward quotes the original's text
  below yours. The composer keeps **Send** unavailable until the original has loaded;
  if it cannot be loaded, the composer says that the original is not included and why,
  and you can then send the message knowingly without it.
- **Saves a copy in your Sent folder.** Mailcow does not do this by itself, so
  WeMailIt stores the message in *Sent*, marked as read, and it appears in the
  conversation. WeMailIt reports that the message was sent as soon as the server
  accepted it; the copy in *Sent* is saved right after, in the background (if a sync
  of the account is running, after it), and its result is reported separately.
- **Checks limits before sending.** By default a message may have at most 100
  recipients and 50 attachments of up to 20 MB each, and be at most 25 MB in total
  (the text counts towards the 25 MB too). A message over these limits is refused
  before anything is sent. The composer gets these limits from the server, so it shows
  the same numbers the server checks, and warns before you press Send.
- **Always sends from your own address.** The From address is the address of the
  mailbox you choose in the composer; the server refuses any other, and it only ever
  uses the mail server settings stored for that mailbox.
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
- **Pressing Send twice sends once.** The web client gives each press of Send a key.
  If the answer is lost on the way back (for example a dropped connection to the
  WeMailIt server), it asks again with the same key, up to three more times; the
  server then reports the first result instead of sending the message again. When it
  still cannot tell, the composer says **May Have Been Sent** and offers no way to send
  the message again: look in *Sent* first.
- **A refused sign-in for sending is not treated as a wrong password.** If the
  outgoing server rejects the sign-in (SMTP code 535), the message is not sent and the
  composer says so, but your saved password is kept and you stay signed in: some mail
  servers need a separate permission or password for sending, so the refusal does not
  prove that your mailbox password is wrong. If the outgoing server only cannot check
  the password right now (a temporary failure such as code 454), WeMailIt reports that
  the mail server is unavailable; nothing is sent and you can try again.
- **Limits per person** on a shared WeMailIt server: at most 20 messages in 10 minutes
  and 200 recipients in an hour, one message at a time. Repeats of a send (same key) do
  not count.
- **Closing the window does not cut off a send.** Once WeMailIt has started handing
  the message to your server, it finishes and remembers the result, even if the app
  or browser tab that asked for it goes away.
- **On a shared WeMailIt server** the same protections as for
  [mail sync](mail-sync.md#on-a-shared-wemailit-server) apply: only your own accounts
  can send, a reply can only refer to your own messages, and the sending server must
  be a public mail server unless the administrator stated that the mail servers are on
  a private network. Who can send from which account follows who can read it (see
  [Whose Mail a Session Opens](sign-in.md#whose-mail-a-session-opens)):
  - signed in with your **WeMailIt password**: from all of your accounts;
  - signed in with your **mailbox password** (Mailbox Login): only from accounts at
    the mail server that checked that password. Your other accounts, their sends and
    their messages behave as if they did not exist, so a reply can only refer to mail
    in an account you can see;
  - a **recovery** or **single sign-on** session cannot send (or read) mail at all.
- **When the administrator changes the mail server**, the mailbox passwords checked
  by the old server are deleted and Mailbox Login sessions end. Your accounts at the
  old server can no longer send: WeMailIt says that no mailbox password is stored for
  the account and contacts no server. Sign in with your mailbox password to get an
  account at the new server.

## Your Password

The same rules as for reading mail apply: passwords are never written to the local mail
store, to logs or to error messages.

## Not Supported Yet

- Checking the sending (SMTP) password when an account is added in the desktop app: only the incoming server is checked, so a wrong sending password shows up on the first send. Use **Change Password** with **Use A Different Password For Sending** to fix it.
- Drafts saved on the server, and editing a message over several sessions. The web
  client keeps a draft only in the open browser tab.
- Including the original's attachments when forwarding (only its text is forwarded).
- An outbox: sending while offline, or retrying later automatically. If sending fails,
  you try again yourself.
- Marking the original message as answered or forwarded after you reply or forward.
- Encryption and signatures (PGP, S/MIME).
- Sign-in with OAuth (for example Google or Microsoft 365 accounts that require it).
- Inline images referenced from the HTML (`cid:` images); images can be attached as
  files.
- Read receipts and delivery status notifications.
