# Sign-In

This page covers how people sign in to the WeMailIt web server, how the
administrator gets back in when something breaks, and where the server keeps its data.
For the first start, see [First Time Setup](first-time-setup.md); for what people see on
the sign-in page, see [Signing In](signing-in.md).

> **What works today.** Local accounts with passwords, Mailbox Login, Single Sign-On
> (OpenID Connect), sessions, the sign-in page, the recovery sign-in page, reading and
> sending your own mail ([Sending Mail](sending.md)) and the administrator settings
> API. People who sign in with Single Sign-On open mail once their mailbox is connected
> or linked; see [Not Available Yet](#not-available-yet) for what is still missing.

## Sign-In Methods

An administrator chooses the methods during setup and can change them later. At least
one method must stay on.

| Method | What it means | Status |
|---|---|---|
| **Local Accounts** (on by default) | People sign in with an email address and a WeMailIt password. Options: self-registration (off by default, optionally limited to listed domains) and the two-step verification policy (`administrators_only`, `everyone`, `optional`). | Password sign-in and [two-step verification](#two-step-verification) work. Self-registration is not available yet. |
| **Mailbox Login** (on by default) | People sign in with their mailbox address and mail password, checked against the configured mail server or another IMAP server. Options: allowed domains, and "add the mailbox automatically" (on by default). | Works; see [Mailbox Login](#mailbox-login). Available only when the IMAP server it checks with is configured. |
| **Single Sign-On** | Buttons for OpenID Connect providers: Authentik, Keycloak, Microsoft Entra ID, Google, or any other ("Generic"). Up to 10 providers. | Works; see [Single Sign-On](#single-sign-on). Needs `WEMAILIT_PUBLIC_URL`. With Mailcow, their mailbox can be connected without its password (see [Mail For Single Sign-On People](#mail-for-single-sign-on-people)); otherwise they open mail once they have linked a mailbox. |

For each Single Sign-On provider you enter a button name, the issuer URL (Google's is
fixed), the client id and client secret, the scopes (default `openid email profile`),
the claim that holds the email address (default `email`; `preferred_username` for Entra
ID), an optional administrators group (see [Administrators Group](#administrators-group)),
whether new people are created automatically or
must be added by an administrator first, and whether the email address must be
verified (on by default). The provider's redirect URL is
`https://<your server>/auth/oidc/<slug>/callback`, where the slug comes from the button
name when the provider is first saved and never changes afterwards.

**Email addresses.** Addresses are compared after trimming and lowercasing **ASCII
letters only** (`Dana@Example.COM` is `dana@example.com`). Other letters are never
folded: Unicode case rules would turn some characters into different ASCII ones (the
Kelvin sign `K`, U+212A, becomes `k`), so one address could name another person.
Domains must be ASCII. A local part with non-ASCII letters is accepted only when it has
no capital letters (`ünal@example.org` works, `Ünal@example.org` is refused as not a
valid address, not read as `ünal@…`). Earlier versions lowercased with Unicode rules,
so stored addresses are already in that form and keep matching when typed in lower
case; someone who used to type capital non-ASCII letters must type them in lower case
now. Single sign-on creates and re-links people only with ASCII addresses
(`email_not_ascii`).

The sign-in page asks the server which methods to show (`GET /api/v1/auth/methods`).
That answer is public and contains only what a sign-in page needs: which methods are
on, whether they work in this version, provider button names, and the domains allowed
for Mailbox Login and self-registration. It never contains client ids, secrets or
server addresses.

## Mailbox Login

A Mailbox Login is `POST /api/v1/auth/login` with `"method": "mailbox_login"`; the
sign-in page sends it when **Mail Account** is chosen. WeMailIt asks the mail server
whether the password is right by logging in over IMAP, and keeps no WeMailIt password
for the person.

**Which server checks the password.** Only the IMAP server the administrator
configured: the Mail Server's (the default) or the custom IMAP server set for Mailbox
Login. Never a host taken from the email address or the request. The connection must
use TLS (implicit TLS or STARTTLS) with a valid certificate, and goes through the mail
engine's [connection policy](#mail-servers-and-the-connection-policy).

**Order of checks.**

1. Setup must be complete (`409`), and Mailbox Login on (`403 method_disabled`).
2. The **same limits as a WeMailIt password sign-in** ([below](#wrong-passwords-and-lockouts)),
   with the same keys: a locked or throttled attempt gets `429` and **the mail server
   is not contacted**.
3. The address must be valid and at an allowed domain, and a password given; otherwise
   the uniform failure below, without contacting any server.
4. At most 2 checks running or waiting per client address (`429` "The server is busy"
   beyond that), then a free slot among the Mailbox Login checks running server-wide
   (`WEMAILIT_MAILBOX_LOGIN_CONCURRENCY`, default 4; waiting at most 5 seconds, else
   `429`). Checks use their own pool of 8 mail server connections, separate from sync.
5. The IMAP login, within 15 seconds.

**Every failure looks the same:** `401 invalid_credentials` with the same body, for a
wrong password, an unknown mailbox, a disallowed domain, a malformed address, the mail
server being unreachable or too slow, and a mailbox whose WeMailIt person is an
administrator or disabled. No WeMailIt account is looked up until the mail server has
accepted the password, so the time taken does not reveal whether a WeMailIt account
exists. The real cause is in the server log, without the address or password.

**What counts as a guess.** Once the password has been sent to the mail server, the
attempt counts against the limits like a wrong WeMailIt password, unless the mail
server clearly said it could not check it:

| Outcome | Counts |
|---|---|
| `NO [AUTHENTICATIONFAILED]`, `NO [ALERT]` or a `NO` with no response code | yes (wrong password) |
| No answer within the time limit after the password was sent, or the connection dropped then | yes (the mail server may have checked it) |
| Any other `NO` (for example `NO [UNAVAILABLE]`, `[SERVERBUG]`), `BAD`, an unexpected reply | no (recorded as `auth.mailbox_check_unavailable`) |
| A failure before the password was sent: name lookup, connection, TLS, greeting | no (recorded as `auth.mailbox_check_unavailable`) |
| Busy (`429`), or the limit on people created reached | no |

For SMTP (used when sending), only `535` is a wrong password; `454`, `534` and other
`4xx` replies are temporary failures (`502 mail_server_unavailable`) and never delete a
stored password. Even a `535` from the outgoing server only fails that send
(`422 send_sign_in_rejected`): the stored password is kept and no session ends, because
the outgoing server may need a permission the mailbox password alone does not give.
Only a refusal by the IMAP server (sign-in, sync, message download) deletes it.

**A limit on people created.** Mailbox Login creates at most
`WEMAILIT_MAILBOX_LOGIN_MAX_PEOPLE` people (default 1000). Beyond that, a mailbox whose
person does not exist yet gets the uniform `401`, recorded as
`auth.mailbox_people_limit`; people already created keep signing in.

**Mailbox Login and WeMailIt accounts.** The sign-in page (the client) chooses the
method; the server never tries the other password. People are matched by email address:
a successful Mailbox Login signs in the person with that address, or creates one with
the role **user**. If that person is an **administrator**, the sign-in is refused (the
uniform `401`): administrators always sign in with their WeMailIt password, so whoever
controls the mail server cannot become a WeMailIt administrator. A person who has both
a WeMailIt password and a mailbox can use either; the session records which.

**What is stored, and when.** Nothing for a failed attempt. After a successful one,
when "add the mailbox automatically" is on **and** the password was checked by the Mail
Server (not a custom IMAP server, whose sending side WeMailIt does not know), the
mailbox is added to the person's mail and the mailbox password is stored encrypted (see
[Stored Mailbox Passwords](#stored-mailbox-passwords)). If the mailbox was added before,
only its stored password is replaced. Adding it runs for at most 8 seconds before the
sign-in answers; it then finishes in the background, and a failure is logged without
undoing the sign-in.

**When the mailbox password changes.** The mail server does not tell WeMailIt. The next
sync or message download that the mail server refuses with the stored password deletes
**that** stored password and ends the person's Mailbox Login sessions that started
before the refused request; the request answers `401` for a Mailbox Login session (the
person signs in again with the new password, which stores it again), or
`422 mail_authentication_failed` for a session started with a WeMailIt password, which
stays signed in. This is recorded in the audit log as `mail.password_rejected`. Each
stored password has a version: if the person signed in again with a new password while
the refused request was still running, the refusal is about a password no longer
stored, so nothing is deleted and no session ends; the request answers
`502 mail_server_unavailable` (try again, which uses the new password) and the audit
log records `mail.password_refusal_stale`. Only a request the person makes does this (a sync they
press, or one that joins a background sync): a refusal met by background sync deletes
nothing and ends no session, because a mail server that refuses every login for a
while would otherwise wipe every active person's stored password unattended. The
account is then left out of background sync until a new password is stored or a Sync
the person presses works, and the audit log records `mail.background_password_refused`
(actor `background-sync`, the person's address as target, repeats within a short time
merged). No stored password at all (nothing was offered to the mail server) deletes
nothing and ends no session either; the request answers as above.

### Whose Mail a Session Opens

Whoever controls the server that checks Mailbox Login passwords could otherwise sign in
as anyone. So a Mailbox Login session can only open mail from the server that checked
its password:

- Each Mailbox Login session records the IMAP server that checked the password (its
  security, host and port). The session sees only that person's mail accounts whose
  IMAP server is that same server. Other accounts, and the mail cached from them,
  answer `404` exactly like ids that do not exist, and such a session cannot add an
  account at another IMAP server. The same holds for sending: such a session sends
  only from those accounts, cannot see what became of sends from the others (their
  Sent-copy outcomes), and a reply or forward cannot refer to a message in them (the
  same answer as for a message that does not exist).
- A session started with a WeMailIt password sees, and sends from, all of that
  person's accounts.
- A single sign-on session opens mail only while the person has a connected mailbox
  (see [Mail For Single Sign-On People](#mail-for-single-sign-on-people)) or a linked (not hidden)
  mailbox at the Mail Server's IMAP server with a saved password (see
  [Linking Your Own Mailbox](#linking-your-own-mailbox)); a saved password for any other
  account does not count. It then sees, and sends from, the accounts at the Mail
  Server's IMAP server, like a Mailbox Login session checked by that server. Without
  such a mailbox (none linked, unlinked, or its password removed after the mail server
  refused it) every mail route answers `403`, the sending limits included. A recovery
  session cannot open mail at all.
- Such a session, and a Mailbox Login session checked by the Mail Server, reaches
  **every** mailbox the person linked at the Mail Server, not only the one whose
  password it used. With one mailbox per person this is the same thing; when more
  mailboxes come, a shared mailbox someone linked will be opened by their Mailbox Login
  too. The Mail Server's operator controls both mailboxes anyway (security review L9;
  to revisit with **Add Another Mailbox**).
- A mailbox the person unlinked is hidden from every session (its ids answer `404`) and
  left out of background sync until it is linked again.
- **When the checking server changes** (Mailbox Login set to a custom IMAP server or
  back, the custom server changed, or the Mail Server changed while Mailbox Login uses
  it), in the same transaction as the change: every Mailbox Login session ends, and
  every stored mailbox password checked by the old server is deleted. The Mail Server
  changing also deletes the passwords stored for it. Recorded as `mail.trust_withdrawn`
  with `mailboxSessionsEnded` and `mailPasswordsDeleted`. Accounts at the old server
  stop syncing and sending (no password, and the connection policy no longer allows
  the server; a send answers `422 mail_authentication_failed` without contacting any
  server);
  their cached mail stays in the mail store (the schema `mail`) but is not shown to
  sessions checked elsewhere.
  An automatically added mailbox at the new server is a new account; the old one is
  left untouched.

A recovery session cannot change any of this (see [Recovery Sign-In](#recovery-sign-in)).

### Linking Your Own Mailbox

**Settings → Mail Accounts** (Account Security, then Mail Accounts in the side
navigation) links the person's own mailbox at the administrator's Mail Server
(`GET`/`POST /api/v1/account/mailbox`). The rules, all on the server:

- Only a session signed in with the **WeMailIt password** links or replaces a password
  (`403` otherwise). A Mailbox Login, single sign-on or recovery session cannot, so a
  mailbox password or a provider alone never adds a mailbox to an account.
- Linking, Replace Password and Unlink do not ask "Confirm It Is You": the mail server
  checking the mailbox password is the proof, and unlinking only takes access away.
- Only one link, unlink or replace runs at a time per person (`409`: "being changed in
  another window"); what is already linked is read after that is settled.
- The Mail Server's IMAP server checks the password **first**; nothing is looked up or
  stored before it accepts it. A wrong password answers `422
  mail_authentication_failed`, an unreachable server `502 mail_server_unavailable`; both
  store nothing. Wrong passwords are counted per person **and mailbox address** (five
  free, then a wait from 30 seconds doubling up to 15 minutes; `429` with
  `Retry-After`); linking a mailbox clears only that address's count, so linking your
  own mailbox again never resets guesses made at another. Each check also takes from
  the address's own verification budget (the one Mailbox Login and sign-ins from new
  places use: 20, one more every 3 minutes) and counts in the server-wide ceiling on
  password checks that Mailbox Login shares. Refused passwords are recorded as
  `mail.mailbox_link_refused` (reason `wrong_password` and the address, repeats
  merged; never the password). The requests themselves are limited per person (20 in
  15 minutes). Every refused check is also a failed IMAP sign-in at the Mail Server
  from WeMailIt's address: on Mailcow, add WeMailIt's address to the netfilter
  allow-list so that guesses cannot get it banned.
- Only after the password was accepted is the address compared with other people's
  WeMailIt addresses: another person's address is refused (`409`, audited as
  `mail.mailbox_link_refused`). So the answer never tells someone without the password
  whose address it is.
- **Administrators** link only the mailbox with their own WeMailIt address (`422
  not_own_address`). Linking does not let a mailbox password sign in an administrator:
  Mailbox Login still refuses administrators.
- When Mailbox Login limits its domains, only those domains can be linked (`422
  domain_not_allowed`), also while Mailbox Login itself is off. One mailbox for now;
  **Add Another Mailbox** comes later. A shared mailbox that is nobody's WeMailIt
  address can be linked by anyone who has its password: the mail server's password is
  the proof.
- The password is stored encrypted as described below and never answered again.
  **Replace Password** (`PUT /api/v1/account/mailbox/{accountId}/password`) checks the
  new one with the mail server first, under the same rules, and moves the account to
  the current Sieve Host. If the administrator changed the Mail Server since the
  mailbox was linked, it is refused (`409`: unlink the mailbox and link it again).
- If saving the link fails after the mail engine stored the account (a database
  error), the engine step is undone and the answer says nothing was saved (`500`); if
  even the undo failed, it says the mailbox may be linked and to reload the page. A
  retry is never refused as "already linked" because of the failed attempt.
- **Unlink** (`POST /api/v1/account/mailbox/{accountId}/unlink`, any normal session of
  the person) removes the stored passwords, then
  the link. It reaches only a mailbox the session itself opens at the Mail Server: a
  Mailbox Login session checked by another server, or a single sign-on session, cannot
  unlink the person's other accounts (`404`, as for an id that does not exist). If
  removing a password fails, the answer is an error and the mailbox stays shown,
  without a saved password; Unlink again finishes it (removing is idempotent). The
  passwords go first so that a failure never leaves a hidden account with a usable
  password, and are removed once more after the mark, in case a Mailbox Login sign-in
  stored one in between. A restore of a kept account that fails at its filter server
  also removes the password it stored. WeMailIt deletes nothing on the mail server and nothing in its own copy:
  the account and its cached mail are hidden, not deleted, and shown again when the
  same address at the same IMAP host is linked again ("shown again"), also after the
  administrator changed the Mail Server's ports or SMTP side (the kept account is moved
  to the new settings, never replaced).
- **Mailbox Login links an unlinked mailbox again.** Signing in with the mailbox
  password is the same proof Link Mailbox asks for, so a Mailbox Login sign-in shows
  the kept account again, with the new password, and marks it linked. This is
  deliberate: otherwise a person who unlinked would sign in with their mailbox and see
  no mail at all. A Mailbox Login sign-in never deletes a hidden account; it only
  replaces an automatically added, shown account whose settings no longer match. It
  does not wait for a link or unlink running in another window; if the two meet, the
  mailbox can end up shown without a saved password, which Replace Password (or the
  next Mailbox Login) mends.
- **Mailboxes an administrator linked with Link To Me** (see
  [Link To Me](install.md#link-to-me)) are separate: they do not count as the person's own
  mailbox, are listed under `administratorMailboxes`, and Replace Password and Unlink above
  answer `409` for them. They are unlinked with
  `POST /api/v1/admin/mailcow/mailboxes/{address}/unlink-from-me`. The person whose mailbox
  it is sees who can open it under `openedBy`.
- **Shared mailboxes** (see [Shared Mailboxes](install.md#shared-mailboxes)) are separate too.
  `GET /api/v1/account/shared-mailboxes` lists those given to the person and those they added;
  `POST …/{address}/add` and `…/{address}/unlink` add and unlink one.
- Audited: `mail.mailbox_linked`, `mail.password_replaced`, `mail.mailbox_unlinked`,
  `mail.mailbox_link_refused`.

### Stored Mailbox Passwords

Mailbox passwords are stored in the `mail_secrets` table of the server's database, one row per
person, mail account and kind of password:

- Encrypted with the master key (AES-256-GCM). The associated data names the owner,
  account and kind (`mail_account_secret/owner/user:<id>/account/<id>/<kind>`), so an
  encrypted value copied to another row, person or account does not decrypt.
- Each row records the id of the key that encrypted it; changing the master key
  re-encrypts them at start with the other stored secrets.
- Written only after the mail server accepted the password, and only for an existing,
  active person.
- Deleted:
  - when the mail account is removed (all of the account's rows, in one transaction);
  - when the person is deleted (the rows reference the person) or disabled (a database
    trigger);
  - when the mail server refuses the stored password, if it is still the version
    that was refused (see above);
  - when the server that checks Mailbox Login passwords or the Mail Server changes,
    for the passwords checked by or stored for the old one (see
    [Whose Mail a Session Opens](#whose-mail-a-session-opens)).
- Each row also records the IMAP server it was checked against and a version number.

The mail itself (accounts, folders, messages, cached message text) is in a separate
schema of the same database, `mail`, which never contains passwords. See
[Data and Backups](#data-and-backups).

### Mail Servers and the Connection Policy

The server's mail engine connects only to the mail servers the administrator configured:
exactly the (host, port) pairs of the Mail Server's IMAP and SMTP side and of Mailbox
Login's custom IMAP server. On top of that, it refuses loopback, private and other
internal addresses, with two exceptions: a configured host given as an IP address may
be exactly that address, and a configured host **name** may resolve to a private
address only when the administrator stated that the mail server is on a private network
(**This Mail Server Is On A Private Network** in First Time Setup, or
`"privateNetwork": true` on the Mail Server through the API; default off; see
[Install](install.md#mail-limits)). Cloud metadata addresses are always refused, also
when a host is given as one (such a host is not even saved: `validation_failed`,
`not_allowed`). The
list is rebuilt at start and whenever the Mail Server or the sign-in settings change,
so mail accounts stop reaching a server the administrator removed.

## Single Sign-On

Single Sign-On uses OpenID Connect with the authorization code flow (with PKCE). Each
provider gets a **Sign In With …** button on the sign-in page.

### Setting Up a Provider

1. Set `WEMAILIT_PUBLIC_URL` to the address people use (for example
   `https://webmail.example.com`). The redirect URL is made from it and from nothing
   else. Without it the buttons show as not available and the start address refuses.
2. At the identity provider, create a confidential web client (an "OAuth2/OpenID
   provider" in Authentik, a "confidential client" in Keycloak, a "web" app
   registration in Entra ID) and register this **redirect URI**:

   ```text
   https://webmail.example.com/auth/oidc/<slug>/callback
   ```

   First Time Setup shows the exact address for each provider. The slug comes from the
   button name when the provider is first saved and never changes.
3. In WeMailIt, enter the issuer URL, client id and client secret (during setup, or
   with `PUT /api/v1/admin/settings/sign-in`). The client secret is stored encrypted
   and never shown again; the settings only say `clientSecretSet`.

WeMailIt reads `<issuer>/.well-known/openid-configuration`. The `issuer` in it must
be the configured issuer exactly (only a `/` after a bare host name may differ), the
provider must support the `code` response type and `S256` PKCE if it lists them, and
every endpoint must be `https`. The client secret is sent with HTTP Basic
authentication, or in the form when the provider lists only `client_secret_post`.

### What Happens When Someone Signs In

1. The button opens `/auth/oidc/<slug>/start`. The server creates a random `state`,
   `nonce` and PKCE verifier, keeps them for 10 minutes in server memory under the
   hash of a random token, and puts the token in its own cookie
   (`__Host-wemailit_oidc`, `HttpOnly`, `Secure`, `SameSite=Lax`, so it comes back
   when the provider sends the browser back). Nothing else reads that cookie.
2. The provider sends the browser to `/auth/oidc/<slug>/callback`. The server removes
   the stored record first, so it can be used once only, even if two requests race.
   Then it checks the `state`, exchanges the code (with the verifier and the client
   secret) for an ID token and checks the token:
   - its signature, with the provider's published keys (RS256, RS384, RS512, PS256,
     ES256 or ES384; `none` and HMAC are refused), the key chosen by `kid`;
   - `iss` is exactly the issuer; `aud` contains the client id (with several
     audiences, `azp` must be the client id);
   - `exp`, `iat` and `nbf`, allowing 60 seconds of clock difference;
   - `nonce` is the one from step 1.
3. Only the ID token is used. Access and refresh tokens are dropped, and nothing from
   the provider is stored except the link described below.
4. The browser goes to `/` signed in (or to the second step, see below). Anything that
   goes wrong sends it to `/?sso=failed`, and the sign-in page says "Single sign-on did
   not work". The reason is never shown to the browser; it is in the audit log. The one
   exception is "You Do Not Have Access Yet" (`/?sso=no_access`), where
   [groups decide who gets in](#groups-decide-who-gets-in).

### Who Gets Signed In

People are found by the provider's **subject** (`sub`), together with the provider,
its issuer and its client id. **Never by email address.**

- **Known subject.** The linked person signs in.
- **New subject.** A new person (role **user**) is created and linked, but only when
  all of these hold:
  - the provider is set to create new people automatically;
  - the token has an email address in the configured claim, and it is ASCII only;
  - with "require verified email" on (the default), `email_verified` is `true`. That
    claim vouches only for the standard `email` claim, so when the provider is set to
    read another claim (for example `preferred_username`), the `email` claim must hold
    the same address (case aside), otherwise the sign-in is refused
    (`email_claim_unverified`);
  - **no person has that email address yet**;
  - fewer than `WEMAILIT_SSO_MAX_PEOPLE` people (default 1000) were created this way.

  **Microsoft Entra ID.** The Entra preset reads `preferred_username` and Entra usually
  sends no `email_verified`. So with "require verified email" on (the default), nobody
  new can sign in through Entra; and even where a token does say `email_verified`, it
  is refused unless its `email` claim equals `preferred_username`. Either turn
  "require verified email" off for Entra, and only if the addresses in your tenant are
  managed by your organisation (then `preferred_username` is used as it is), or set the
  email claim to `email` if your tenant sends a verified `email`.

  **Authentik.** Since version 2025.10 its default `email` mapping sends
  `email_verified: false` for everybody. So with "require verified email" on, nobody new
  can sign in. Turn it off if only administrators can change email addresses in your
  Authentik; or keep it on and give the provider an `email` scope mapping of your own that
  sends `true`. Linking your own account in Settings → Sign-In Methods works either way;
  a re-link always needs `true`.
- **The address belongs to an existing person.** The sign-in is refused. WeMailIt
  never links a provider identity to an existing account (WeMailIt password, Mailbox
  Login or administrator), so whoever controls the identity provider cannot take over
  an account by giving an identity that address. The one exception is a person an
  administrator allowed to **re-link** (see [Re-Linking People](#re-linking-people)).
- **"Only People An Administrator Has Added".** Nobody new is created automatically.
  People already linked sign in as usual; anyone else is let in only if an
  administrator added them first on the Single Sign-On page (see
  [Adding People](#adding-people)); otherwise the sign-in is refused (`not_added`).
- **"Only People In A Group".** The provider's groups decide at every sign-in, for new
  and existing people (see [Groups Decide Who Gets In](#groups-decide-who-gets-in)).
- A person created by Single Sign-On cannot use Mailbox Login, so a mailbox password
  cannot take over the person either.

**Administrators.** Single sign-on makes someone an administrator only through the
provider's [Administrators Group](#administrators-group). An identity linked to any
other administrator is refused unless **Allow Administrators** is on
(`singleSignOn.allowAdministrators`, off by default). Turning it on asks
"Confirm It Is You"; turning it off ends administrators' single sign-on sessions.

**Second step.** WeMailIt never asks for its own code after single sign-on: the provider
decides how people prove who they are, two-step verification included.

**Mail.** A single sign-on session opens mail once the person's mailbox is connected (see
[Mail For Single Sign-On People](#mail-for-single-sign-on-people)) or they have linked one
with its password (see [Whose Mail a Session Opens](#whose-mail-a-session-opens));
otherwise every mail route answers `403`.

### Groups Decide Who Gets In

Choose **Only People In A Group** under Who Gets In on the
[Change Provider](#change-provider) form, and enter the **Users Group**: the group's name
at your provider, exactly, including capital letters. Then, at every sign-in through it:

- **In the users group:** they can use WeMailIt as a user. A new person gets an account
  at their first sign-in, under the same address rules as above.
- **In the [Administrators Group](#administrators-group):** they can use WeMailIt as an
  administrator. They do not need to be in the users group too.
- **In neither:** the sign-in is refused (`not_in_group`), and the sign-in page says "You
  Do Not Have Access Yet" (`/?sso=no_access`). Nobody is created. Somebody who already has
  an account keeps it and its mail, but every other session through this provider ends,
  and so does a role the administrators group gave. Back in a group, they are the same
  person again.
- **No list of groups** in the ID token (no `groups` claim, or one that is neither a list
  nor a name): refused too (`groups_missing`). The provider's card says "Sends No Groups"
  until a sign-in has a list.

**In Authentik** nothing needs changing except the groups: its default `profile` mapping
sends the names of a person's groups. Its default `email` mapping says no address is
verified, so new people can sign up only while **Require A Verified Email Address** is off.

**When someone leaves the group.** Providers do not tell WeMailIt, so a sign-in through
such a provider lasts **1 day** at most instead of 7. Turning the choice on signs nobody
out, but shortens open sessions to a day too, and somebody waiting at the second step may
still finish it. Changing the users group signs nobody out either: people only in the old
group keep an open session up to a day. To end access at once, use Block in People.

**What the groups do not decide:** sign-ins with a WeMailIt password or its passkeys (so
the administrator from First Time Setup always gets in), desktop apps already linked, and
sign-ins through another provider. Block stops all of them.

Linking your own account in Settings → Sign-In Methods needs one of the groups too
(`why=no_access`). Changing the choice or the users group needs a fresh "Confirm It Is
You". An administrator through the administrators group cannot change the choice to or
from this one, the users group, or the issuer or client ID while groups decide. First
Time Setup does not offer this choice.

### Mail For Single Sign-On People

With a connected Mailcow, a read-write key and changes allowed (see
[Mailcow Control](install.md#mailcow-control)), WeMailIt can connect the mailbox of someone
who signs in with a provider. Nobody types a mailbox password: Mailcow makes an app password
that only WeMailIt knows, as for [Link To Me](install.md#link-to-me). It works with the
default settings of Authentik.

**Connect Mailboxes**, in the **Mail** card of [Change Provider](#change-provider), says who
decides:

| Choice | What happens |
|---|---|
| **Ask An Administrator** (default) | The person signs in and sees that their mail waits. An administrator presses **Connect Mailbox** in People on the Single Sign-On page. |
| **Automatically** | The mailbox is connected when the person opens Mail after signing in. Only sign-ins from the moment you choose this count. |
| **Off** | Nobody gets a mailbox by signing in. An administrator can still connect one. |

**Think before choosing Automatically.** WeMailIt then trusts every address the provider
sends, also when the provider does not mark it as verified (Authentik does not by default).
Someone who can change their own email address at the provider could open a colleague's mail.
Choose it only when people cannot change their own address there. The form asks you to tick
that, and saving asks "Confirm It Is You".

The administrator's word for that is recorded under Changes.

People who signed in before you chose Automatically, or before you changed the **Email
Claim**, have to sign in again first; Mail tells them so. What the provider sent under the
old rule opens nothing.

Which mailbox, always:

- Only the mailbox whose address is exactly the person's WeMailIt address **and** the address
  the provider sent at their last sign-in. An alias is not enough.
- Never one that is another WeMailIt person's address or linked mailbox.
- Never another one later: when the provider sends a new address, or another provider account
  is linked to the person, the mailbox does not move by itself. An administrator can
  connect it again, by the same rule for the address.
- Never one whose sign-in is blocked, or that has IMAP off, in Mailcow.

**Require A Verified Email Address** (under Who Gets In) is separate: it decides whether a
new person gets an account. With Authentik's defaults it keeps new people out.

**What the person sees.** Mail says how it stands: connecting, waiting for an administrator,
no mailbox found, blocked, or that the mail server did not answer. It looks again once a
minute and on **Check Again**. It never says whose an address is instead. Settings → Mail
Accounts shows the mailbox with **Disconnect**.

**Disconnecting.** The person (Settings → Mail Accounts) or an administrator (Single Sign-On
page) can disconnect it. WeMailIt erases its app password and turns it off in Mailcow; no
mail is deleted. It then does not connect by itself again. What the person disconnected they
can connect again, unless an administrator presses **Keep Disconnected**; what an
administrator disconnected only an administrator can. The
connection also ends when the person is blocked, or their provider account is unlinked.
Turning Single Sign-On off, or Connect Mailboxes to Off, ends no connection: an administrator
can still disconnect each person.

**When it does not work.** If Mailcow makes an app password that then does not work, WeMailIt
turns it off and waits 15 minutes before it makes another by itself, each time longer, up to a
day. **Connect Mailbox** on the Single Sign-On page does not wait.

**Stopped working.** When the mail server no longer accepts the app password (turned off or
deleted in Mailcow), Mail offers **Connect Again**, which makes a new one.

Connecting, disconnecting, changing the setting, and an address that WeMailIt refused because
it is somebody else's or not the one it should be, are listed under Changes in
Administration → Mailcow. A recovery sign-in can do none of this.

This has been tested against a stand-in for Mailcow, not yet against a real one.

### Administrators Group

Set it in First Time Setup, or later on the [Change Provider](#change-provider) form.
When a provider has an **Administrators Group**, WeMailIt reads the groups in the ID
token (the `groups` claim) at every sign-in through it:

- **In the group:** the person becomes an administrator before the two-step rules are
  applied. A policy for administrators then counts at that same sign-in, but only while
  **Ask after single sign-on** is on: it is off by default, and then they get in with no
  second step from WeMailIt. Turn it on, or ask for one at the provider. Their other
  sessions and trusted browsers end. **Allow Administrators** is not needed for them.
- **No longer in the group:** they are an ordinary person again **at their next sign-in**
  through the provider. Until then an open session keeps the role (at most 7 days, 1 day
  where groups decide who gets in, or 12 hours unused). Somebody whose account at the provider is deleted has no next sign-in,
  so they stay listed as an administrator. To take the role away at once, use Remove Link
  on the Single Sign-On page or Block in People.
- The name must match exactly, including capital letters. If the provider sends no
  `groups` claim, nobody is in the group.

Authentik sends `groups` with the `profile` scope, which is asked for by default. Keep
**Include claims in id_token** on in the Authentik provider. Other providers may need a
`groups` claim added to the ID token; some (Microsoft Entra ID) send ids, not names.

Who is left alone:

- **People with a WeMailIt password** are never made administrators by the group: the
  password would keep working after they leave it.
- **Administrators who did not get the role from the group**, such as the one made in
  First Time Setup, never lose it, whatever the group says.
- A person signing in for the first time after Add Person, or with a re-link, gets the
  role at their next sign-in.

An administrator through a group cannot block an administrator who is not, reset their
two-step verification, remove their keys or link, allow them to re-link, lock or unlink
their desktop apps, or make or withdraw a password link for them (`409`). They also
cannot set or change a users group or an administrators group, or the issuer or client ID
of a provider that has an administrators group, so they cannot keep the role through a provider of their own; they can
clear a group or remove a provider. So whoever runs the provider cannot take over the
administrator WeMailIt was set up with. In every other way they are full administrators.
For example, they can turn Local Accounts off, and that administrator then signs in with
the administrator recovery sign-in, and they can manage every mailbox in Mailcow: give the group only to people you would trust with the whole server.

Everyone who has the role through the group loses it at once when the provider is
removed, its issuer or client id changes, or the group setting changes. Those still
entitled get it back when they sign in again. Changing the setting asks
"Confirm It Is You". The audit log records `sso.administrator_given` and
`sso.administrator_taken`.

> **After an update from 0.4.0 or earlier:** a group that was already saved starts to
> count. Before, it was stored and not used.

### Changing a Provider

- **Changing the issuer or the client id** ends every single sign-on session and
  deletes that provider's identity links. Nobody is deleted: their mail, contacts and
  settings stay. But they **cannot sign in with single sign-on until an administrator
  allows them to re-link** on the Single Sign-On page (see
  [Re-Linking People](#re-linking-people)). Changing the issuer back does not bring the
  links back. The change also cancels every outstanding re-link permission for that
  provider. Sign-ins that were in progress fail. A new issuer also needs the client
  secret again.
- Because of that, `PUT /api/v1/admin/settings/sign-in` refuses such a change with
  `409 conflict` while the provider has identity links; the message says how many it
  would remove, and nothing is saved. Send it again with
  `"singleSignOn": { ..., "removeIdentityLinks": true }` to go ahead. The web client
  does this on the [Change Provider](#change-provider) form, after a warning that names
  the people who lose their link.
- Adding or removing only a trailing `/` on the issuer is not a change: the links and
  sessions stay (the stored links follow the new spelling). The stored issuer does
  change, so the provider's outstanding re-link permissions and added people are
  cancelled; the Change Provider form says so before saving.
- **Removing a provider** deletes its identity links too (they could never match
  again), so it is refused with the same `409 conflict` while the provider has links,
  until it is sent with `"removeIdentityLinks": true`. Its people stay, but cannot be
  re-linked to another provider (re-link is only for a person whose link to that same
  provider was removed): they sign in another way. Removing a provider also cancels
  its re-link permissions and forgets its link history.
- Removing a provider, or turning Single Sign-On off, ends the sessions signed in
  through it. Removing a provider ends the administrator's own session too when they
  signed in with that provider (the Remove Provider dialog says so first); turning
  Single Sign-On off keeps the administrator's own session.
- **"Confirm It Is You"** (`403 confirm_required` otherwise; nothing is saved) is needed
  to change a provider's **issuer** (a trailing `/` alone does not count), **client
  id**, **email claim**, **require verified email** or **who gets in**, to turn its
  **private network** setting on, to turn **Allow Administrators** on, to make the
  two-step policy looser, to **add** or **remove** a provider, to turn **Mailbox Login** on, and
  to change the server that checks Mailbox Login passwords (another custom IMAP server,
  or switching between that and the Mail Server; while Mailbox Login uses the Mail
  Server, `PUT /api/v1/admin/settings/mail-server` asks for it too when the change gives
  Mailbox Login another IMAP server), as these decide who can get in as whom, whose
  mail a sign-in opens and where the server connects. Turning Mailbox Login off, or
  changing only its allowed domains, does not ask. The server makes this decision in
  one place for every route that saves sign-in settings (`PUT
  /api/v1/admin/settings/sign-in` and the Single Sign-On page's routes), checked after
  the `409` for links. First Time Setup saves providers without it: there is no
  session to confirm yet.
- Changing the email claim also cancels every outstanding re-link permission for that
  provider. Changing the issuer, client id, email claim or who gets in cancels the
  provider's added people who have not signed in yet.

**The button is greyed out?** The server has no `WEMAILIT_PUBLIC_URL`, or no client
secret is stored for the provider. The [Single Sign-On page](#the-single-sign-on-page)
says which. With an `https://` address `WEMAILIT_TRUSTED_PROXIES` must be set too, or
the server does not start; see [Behind a Reverse Proxy](#behind-a-reverse-proxy).

### The Single Sign-On Page

Administrators open it from the account menu: **Administration**, then **Single
Sign-On** in the side navigation (next to Two-Step Verification). It shows:

- **Provider**: issuer, client id, whether a client secret is set (the secret itself is
  never shown or sent to the browser), the redirect URI with a Copy button, Who Gets
  In, Require Verified Email, Private Network, the
  [Administrators Group](#administrators-group), and Allow Administrators (a server
  setting, the same for every provider). **Change Provider** opens the provider form.
  **Test Connection** checks the saved provider's issuer and signing keys, with the same
  answers as in First Time Setup (see
  [Test Connection](first-time-setup.md#test-connection)). It never sends the client
  secret, changes nothing and does not ask "Confirm It Is You". At most ten tests every
  15 minutes. The answer stays until you leave the page or test again. A recovery
  sign-in cannot test.
- **People**: everyone who signs in with that provider, or whose link to it was
  removed and who has no link to any provider, with their status (**Linked**, with a
  **Re-Linked** tag for 7 days after a re-link; **Not Linked**; or **Re-Link Allowed**
  with the days left), their **Mail** (connected or not, and why; see
  [Mail For Single Sign-On People](#mail-for-single-sign-on-people)) and their last single
  sign-on sign-in, then the people added who
  have not signed in yet (**Added · Not Signed In Yet**, with the days left and who
  added them). Disabled people are not listed. Each row has its action: **Remove
  Link**, **Allow Re-Link**, **Cancel Re-Link** or **Cancel** (an added person).
  **Add Person** is in the card's header while the provider is set to "Only People An
  Administrator Has Added".
- A notice at the top while anyone is **Not Linked**, saying how many people cannot
  sign in and why, and one while people wait for their mail.

### Change Provider

The form has the provider's settings as stored: Provider Type (it only changes the
help on the page, except Google, which uses its fixed issuer), Button Name, Client ID,
Issuer Or Discovery URL, Client Secret, the Redirect URI (read-only, with Copy; it
never changes, also when the button name does), Scopes, This Provider Is On A Private
Network, Email Claim, Who Gets In, Users Group, Administrators Group, Require A Verified Email
Address and Allow Administrators To Sign In With Single Sign-On (a server setting, the
same for every provider), and Connect Mailboxes (see
[Mail For Single Sign-On People](#mail-for-single-sign-on-people)). Nothing changes until
**Save**.

- **The client secret** is never shown. It shows **Set** and **Replace Secret**; a new
  secret is sent only when one is typed there (**Show** and **Hide** reveal what was
  typed; **Keep Current Secret** closes the field). A new issuer needs it again.
- **What saving will do** comes from the server, which checks the form as it is typed
  without saving anything and never receives the secret for that check
  (`POST .../providers/{providerId}/check`): the notes under Issuer, Client ID and Email
  Claim (how many links a new issuer or client id removes, whose re-link permissions and
  added people are cancelled, "Only the "/" at the end changed. Links stay.") and the
  line by Save (whether saving removes links or asks "Confirm It Is You").
- **Field errors** come from the server's checks, under each field, with a summary at
  the top; nothing is saved. Only two are checked in the browser, because the server
  cannot see them: an empty email claim, and an open new-secret field left empty.
- **The Administrators Group** can be left empty: then single sign-on makes nobody an
  administrator. Changing or clearing a group takes the role at once from everyone who
  had it through the old one, and the form says so first.
- **Saving** (`PUT .../providers/{providerId}`) takes one of three paths. A change that
  touches nobody's access saves at once. A change of who can get in (email claim,
  administrators group, require verified email, who gets in, turning Allow Administrators on), turning
  Private Network on or choosing Automatically under Connect Mailboxes asks "Confirm It Is You" first. A change that removes links (a new
  issuer or client id while people are linked) is answered `409` until it is
  acknowledged (`removeIdentityLinks: true`): the page shows the warning with the real
  count and the people who lose their link, the administrator ticks "I Understand…",
  then "Confirm It Is You", then it is saved. Recorded as `sso.provider_changed`.
- **Someone else's change.** The page sends back the provider's `version` from when
  the form was opened. When the provider (or Allow Administrators) was changed since,
  by another administrator or in another tab, nothing is saved (`409 conflict`): the
  form says "This provider was changed by someone else after you opened the form, so
  nothing was saved. Close the form and open Change Provider again to see the current
  settings." `PUT /api/v1/admin/settings/sign-in` takes the same check: each existing
  provider in `singleSignOn.providers` may carry its `version` from `GET
  /api/v1/admin/single-sign-on`, and a stale one refuses the whole save (`409`) before
  anything else is checked. Without `version` a provider is saved as sent. The web
  page always sends `version`; an API client that leaves it out (here or on `PUT
  .../providers/{providerId}`) gets no protection against a change saved meanwhile.
- A `409` that is about links carries `fields: [{ "field": "removeIdentityLinks",
  "code": "links_at_risk" }]`, so it is never mistaken for the others.

**Remove Provider**, at the bottom of the form, shows how many people lose their link
and who, which re-link permissions and added people are cancelled, for the only
provider that single sign-on is turned off, and, when the administrator signed in with
this provider, "You are signed out too, because you signed in with …". It needs the
acknowledgement while people are linked, then "Confirm It Is You"
(`POST .../providers/{providerId}/remove`). The page always asks first with
`removeIdentityLinks: false`; when the server answers that links would go, it loads who
is linked now, and only when that is exactly the people the box was ticked for does it
send `true`, with their ids as `expectedLinkedPeople`. The server compares those ids
with who is linked inside the removal itself and answers `409` (field
`expectedLinkedPeople`, code `links_at_risk`) when they differ, so a link made between
the check and the removal is never removed unagreed. The web page always sends
`expectedLinkedPeople` with `true`; an API client that sends `true` without it removes
whoever is linked at that moment, with no such check. If someone linked in the meantime,
the dialog shows the new count and people and asks for the tick again; nothing was
removed. It ends that provider's
sessions (the administrator's own too, when it came from this provider), deletes its
links, re-link permissions and added people, and deletes no person. When it is the only provider single sign-on is turned off, and
when single sign-on is the only sign-in method that is on, removal is refused (`409`:
turn on another method first). Recorded as `sso.provider_removed`.

### Removing a Link

**Remove Link** on a linked person's row shows a dialog
with their address, when they were linked and their last sign-in
(`POST .../providers/{providerId}/people/{userId}/remove-link`). It removes that one
link and keeps it in the link history, so the person shows **Not Linked** and can be
allowed to re-link (see [Re-Linking People](#re-linking-people)). Their sessions and
sign-ins in progress through that provider end now. Nobody is deleted. Recorded as
`sso.link_removed` (provider, person, sessions ended).

- An administrator cannot remove their own link (`409`: "You cannot remove your own
  link. Ask another administrator.").
- The removed identity (provider, issuer, client id and subject) is remembered. With
  "Create An Account Automatically", the same account at the provider is not made a new
  person, whatever address it now sends: the sign-in is refused (`link_removed`).
  Otherwise, an identity whose address changed at the provider would come straight back
  as a new person and undo the removal. A new link of the identity clears it: the
  person re-linking with a permission, or an added person's sign-in. Allowing a re-link
  alone does not, so a permission that is cancelled or expires unused leaves the
  identity refused. Removing the provider forgets it. A person deleted takes it with them.

### Linking Single Sign-On Yourself

**Settings → Sign-In Methods** shows the person's WeMailIt password, linked mailbox and
one card per provider (`GET /api/v1/account/sign-in-methods`). **Link** connects an
existing account to a provider (`POST /api/v1/account/sso/{providerId}/link`):

- Only from a session signed in with the **WeMailIt password**, and only with
  "Confirm It Is You" in the request itself: the WeMailIt password, and the
  authenticator or recovery code too when two-step verification is on (`422
  validation_failed` on `password` or `code`; the same lockouts as signing in). An
  earlier confirmation does not count. The answer is the provider's address; the
  browser goes there with a single-use,
  short-lived sign-in in progress bound to this session and this browser.
- When the provider sends the browser back, the link is made only if, at that moment,
  the same session is still signed in in the same browser, the provider and single
  sign-on are still on, the provider's `email` equals the person's WeMailIt address, and the identity is not linked to,
  or was removed from, anyone else. Anything else links nothing and returns to
  `/settings/sign-in-methods?sso=link_failed&why=…` with only a reason class
  (`mismatch`, `unverified`, `taken`, `administrator`, `removed`, `not_added`, `no_access`, `failed`), never the
  provider's address. A return in another browser or after the session ended is
  recorded too (`sso.self_link_refused`, reason `session_changed`). So a
  provider account can never take over another WeMailIt account, and a WeMailIt account
  cannot claim a provider account without both proofs.
- **The address need not be verified** (`email_verified`), whatever the provider's
  "Require Verified Email" says: the person has just proved both accounts, one with its
  password and the other by signing in to it. The comparison only catches a sign-in with
  the wrong provider account. The provider is asked to have the person **sign in again**
  (`prompt=login`; Google asks which account), so that a session somebody else left open
  there is not linked by mistake. The exception is a link an administrator removed and
  allowed again: then `email_verified` must be exactly `true` (`why=unverified`), as
  for every re-link. Linking adds a way in, so whoever knows a person's WeMailIt password
  (and has their second step, when it is on) could link a provider account of their own;
  the link is shown on the person's page and recorded as `sso.self_linked`.
- **Administrators** link only while **Allow Administrators** is on (`403` at the start,
  refused again at the return), as for their sign-ins.
- A provider set to **"Only People An Administrator Has Added"** refuses self-links
  (`403`; it is not offered on the page unless already linked): only an administrator
  adds people to it.
- **After an administrator's Remove Link** (or a provider change that removed links),
  the person cannot link that provider again themselves unless an administrator
  allowed a re-link that has not expired (`403`, `why=removed`). For this, the
  provider's page lists everyone with a WeMailIt password whose link an administrator
  removed, and **Allow Re-Link** can be given to them (whatever their origin or other
  links), but never by an administrator to themself (`409`, as for Remove Link; Allow
  Re-Link For All leaves the administrator asking out too); signing in with the
  provider still does not re-link them. **Allow Re-Link
  For All** still covers only the people it always did. A person's own Unlink does not count as a removal: they may link again, and the
  provider's page does not show them as "Link removed". The link history records who
  removed it.
- **Unlink** (`POST /api/v1/account/sso/{providerId}/unlink`) needs a fresh "Confirm It
  Is You" and ends that provider's sessions. It is refused (`409`) while it is the
  person's only way in. Only ways that work now count: the WeMailIt password (password
  sign-in on and a password set); another linked provider that is usable (single
  sign-on on, its client secret present, and administrators allowed if the person is
  one); or Mailbox Login (on, the person is not an administrator, single sign-on did
  not create them, no other provider link is left, and they have a linked main mailbox
  at the Mail Server: only then would Mailbox Login sign them in).
- **Linking a provider turns off Mailbox Login for that person** (security review L4):
  Mailbox Login refuses anyone with a provider identity, so a person who signed in with
  their mailbox password, set a WeMailIt password and then linked single sign-on gets
  the usual `401` from Mailbox Login. It fails closed; the page does not say so yet.
- Starting a link is limited per person (`429`). Audited: `sso.self_linked`,
  `sso.self_link_refused` (with the reason), `sso.self_unlinked`.

### Adding People

For a provider set to "Only People An Administrator Has Added", **Add Person** asks for
a name and an email address
(`POST .../providers/{providerId}/invitations`). Not from the recovery sign-in.

- Nobody is created now. The next time someone signs in through that provider with
  that address, WeMailIt creates their
  account (role **user**; added people are never administrators) and links it. The
  address is the standard **`email` claim** (whatever claim the provider is set to
  read), **ASCII only** as sent, equal to the added address. `email_verified` must be
  exactly `true`, unless the provider's **Require Verified Email** is off: then whoever
  can set that address on an account at the provider can use the invitation, also one made
  while the setting was on; the provider's issuer and client id must still be the
  ones it was added under; and `WEMAILIT_SSO_MAX_PEOPLE` applies.
- It works **once** and lapses after **7 days**; **Cancel** on the row withdraws it
  without asking to confirm. Changing the provider's issuer, client id, email claim or
  who gets in, removing the provider, or anyone getting that address (for example
  someone created another way) cancels it.
- The address must be plain ASCII, valid, not anyone's address already (use Allow
  Re-Link for a person whose link was removed) and not already added; the dialog shows
  the server's message under the field.
- A sign-in that was waiting for a second step while the server was updated to the
  version that no longer asks for one still finishes as before. Setting up two-step verification
  needs a person, so that provider sign-in created a **provisional person** and link
  that **claim** the invitation. A provisional person is not a person yet: it is not
  listed on the administration pages, does not count as linked, and nobody can sign in
  to it any other way (no password, no Mailbox Login, no other provider account, no
  re-link). Only finishing the second step makes them a person and uses the invitation
  up (`sso.person_joined`). The same account signing in again in another browser
  continues as the same provisional person; another account with the address finds
  the invitation claimed (`not_added`) while that sign-in is open.
- If the second step is cancelled, abandoned (its pending sign-in expires after 15
  minutes) or refused, the provisional person is deleted, at once or by the clean-up
  within a minute, and the invitation is usable again until it lapses. **Deleting a
  provisional person is not a permanent delete of a real user**: it never had a
  session, mail, contacts or settings, and nobody could ever sign in to it. **Cancel**
  on the added person's row, or a provider change that cancels added people, also
  deletes a provisional person and ends its pending sign-in.
- A claim does not outlive the invitation for long: it ends 30 minutes (twice the
  15-minute set-up time, enough to set up the second step and save the recovery codes)
  after the invitation's own expiry, however often the person signs in again. After
  that the sign-in is refused (`not_added`), the provisional person is deleted and the
  invitation goes. Until then a claimed invitation stays on the page, even past its
  expiry date, and **Cancel** works on it.
- Recorded as `sso.person_added`, `sso.person_add_cancelled` and `sso.person_joined`
  (written when they sign in; the actor is the new person, with who added them).

### Re-Linking People

After an issuer or client id change, the people whose link was removed are **Not
Linked**. An administrator can choose **Allow Re-Link** for one person, or **Allow
Re-Link For All Not Linked** for everyone it can apply to. Both ask "Confirm It Is
You" first, then a dialog that says exactly what will happen. From the recovery
sign-in, Allow Re-Link For All is refused (`403 forbidden`) and Allow Re-Link works
only for a person who is not an administrator (`409 conflict`).

What it does: the **next time** that person signs in through the provider, and the
provider says their email address is **verified** and it matches the email address of
their WeMailIt account, WeMailIt links that sign-in to the existing account. After
that they sign in as usual. When a second step is asked after single sign-on, the link
is made only when the second step is done, in the same step that opens the session;
until then nothing is linked and the permission is not used, so a sign-in abandoned
at the second step changes nothing.

The risk, in plain words: **whoever signs in at the provider with that email address
gets that WeMailIt account.** Only allow it if you trust the provider to confirm
email addresses. The rules that limit the risk:

- It works **once**, and lapses after **7 days**. It can be cancelled on the page until
  then (**Cancel Re-Link** does not ask to confirm: it only takes access away).
- The email must be **verified**, and it is always the standard **`email` claim**:
  the token must carry `email_verified` exactly `true` (even when the provider's
  "Require Verified Email" is off), and the address is read from `email` whatever
  claim the provider is set to read (`email_verified` says nothing about other
  claims). A token without an `email` claim never re-links anyone. The address must
  be ASCII only.
- It is tied to the provider's **current issuer and client id**. Another change of
  either, or of the provider's email claim, cancels it.
- It only applies to people **created by single sign-on** whose **link to this
  provider was removed**, with **no WeMailIt password**, **not disabled** and **linked
  to no provider** (someone linked to another provider signs in with that one).
  Disabling the person, or the person becoming linked to any provider, cancels it.
  People never linked to the provider are not listed for it and cannot be allowed.
- **Administrators** only while **Allow Administrators** is on, checked when it is
  allowed and again when it is used. With it off their row shows the action disabled,
  and the bulk action leaves them out.
- A provider identity already linked to someone else is never moved: that sign-in goes
  to the person it is linked to, and the permission stays unused.
- The sign-in still goes through the usual checks afterwards (disabled people,
  administrators, the second step if one is asked). When the second step is done,
  every rule above is checked again (single sign-on still on, the provider's issuer
  and client id unchanged, the permission still there, the person's address, not
  linked); if any fails, the sign-in is refused and the code entered is not used up.
  Two sign-ins waiting for their second step with the same permission cannot both
  finish: the first one uses it.
- Allowing, cancelling and using it are recorded in the audit log (below). Nobody is
  ever deleted.

The permission is a record on the server (the person, the provider, its issuer and
client id, who allowed it and when it expires). Expired permissions are removed by the
server's regular clean-up.

**People unlinked before this version.** Whose link to which provider was removed is
recorded only since re-linking was added. For people unlinked before, the upgrade adds
that record only where the provider is certain: exactly one provider exists, the
person was created by single sign-on after it was added and is linked to no provider,
and the audit log records no provider removal (the date shown is the provider's last
change). Anyone else unlinked before cannot be re-linked: they are not listed. There is
no way yet to link them by hand.

### Connections to the Provider

The server makes three kinds of requests: the discovery document, the signing keys
and the token request. All of them:

- use `https` only, with certificates checked against the system's trust store;
- go only to public addresses. The server resolves the name, checks every address and
  then checks the address it actually connected to. Private, loopback and link-local
  addresses are refused, unless the provider is set with `"privateNetwork": true`
  (default off; **This Provider Is On A Private Network** on the Change Provider form,
  where turning it on asks "Confirm It Is You"): then only the issuer's own host and
  port may be private.
  Cloud metadata addresses (such as `169.254.169.254` or `fd00:ec2::254`, also inside
  IPv6 forms that carry them: IPv4-mapped, NAT64 `64:ff9b::/96`, and the local-use
  NAT64 prefix `64:ff9b:1::/48` in any RFC 6052 layout) are always refused, also when
  the issuer names one directly and on a private network; such an issuer is not even
  saved (`validation_failed`, `not_allowed`);
- do not follow redirects, wait at most 10 seconds, and read at most 256 KiB;
- run at most 8 at a time.

The discovery document and the keys are kept for an hour. A failed discovery is
remembered for 10 seconds, and only one discovery request per provider runs at a
time, so a burst of starts asks the provider once. A token signed with an unknown key
fetches the keys again, at most once a minute.

### Limits and Audit

Both addresses are limited to 30 requests per minute per client address. At most 20
sign-ins started from one client address are kept in progress (a newer one drops the
oldest). A start sent by a page on another site (`Sec-Fetch-Site: cross-site`) is
refused (`cross_site_start`), so another site cannot start sign-ins in someone's
browser; a typed address, a link from WeMailIt itself, and browsers that do not send
the header go ahead.

A session already open in the browser stays until the new sign-in has finished
(including its second step, if one is asked); only then is it replaced. A sign-in that
fails or is abandoned leaves it as it was.

The audit log records `auth.signed_in` (with `method: single_sign_on`, the provider
and whether the person was created), `auth.second_step_required`, and
`auth.sso_refused` with the provider and a reason class: for example
`state_invalid`, `code_refused`, `token_signature`, `token_audience`, `token_time`,
`email_unverified`, `email_claim_unverified`, `email_not_ascii`, `account_exists`,
`administrator`, `people_limit`, `settings_changed` (single sign-on was turned off, or
the provider's issuer or client id changed or it was removed, while the sign-in was in
progress; checked again in the transaction that signs the person in),
`provider_address_refused`, `cross_site_start` or `link_removed` (an identity whose
link an administrator removed); `relink_unavailable` (with `secondStep: true`) when a
re-link waiting for its second step can no longer be made; and `not_added` (with
`secondStep: true`) when an added person's invitation was cancelled while their
second step was open.
Setting up or changing providers is recorded with the settings (`issuerChanged`,
`clientIdChanged`, `identityLinksRemoved`, `identityLinksMoved`,
`providerRulesChanged`). Re-linking is recorded as `sso.relink_allowed` (with the
provider, the person and the expiry; the bulk action writes **one** entry with
`bulk: true`, how many were allowed and left out, and up to 200 of their addresses,
so it cannot push older entries out of the capped log), `sso.relink_cancelled` and
`sso.relinked` (when the person signed in and was linked again, written with the
session; the `auth.signed_in` entry then has `relinked: true`). The Single Sign-On page
also records `sso.provider_changed` and `sso.provider_removed` (with the same details as
a settings change), `sso.provider_tested` (with the provider, its host and what was
found), `sso.link_removed`, `sso.person_added`, `sso.person_add_cancelled`
and `sso.person_joined` (the `auth.signed_in` entry then has `added: true`); a sign-in
refused because nobody added that address is `not_added`. Secrets and tokens are never
recorded.

## Passwords

- At least 12 characters, at most 256, and not the email address.
- Stored only as Argon2id hashes (19 MiB memory, 2 passes, 1 lane). Hashes made with
  older parameters are upgraded at the next successful sign-in.
- Changing your password signs out all your other sessions, ends pending sign-ins and
  forgets trusted browsers.

### Resetting Someone's WeMailIt Password

When someone forgot their WeMailIt password, an administrator makes a **one-time
password link** for them, and they choose the new password themselves. Nobody else
sees it, the administrator and WeMailIt included. WeMailIt cannot send mail itself, so
the administrator passes the link on (by a channel they trust, not to the person's
WeMailIt mailbox, which they cannot open).

Where: **Reset WeMailIt Password** in the person's panel on **Administration · People**
(the WeMailIt Password item), or in their row on **Administration · Two-Step
Verification** (next to **Reset Two-Step**). API: `POST
/api/v1/admin/people/{userId}/password-link` with `stopCurrentPassword` (default
`true`) and an optional `reason`.

- It asks "Confirm It Is You".
- Only for people **with a WeMailIt password who are not blocked**. People who sign in
  with their mailbox password or single sign-on have no WeMailIt password to reset.
  Never for your own account (change it in Account Security); another administrator is
  allowed.
- The link is `https://<server>/set-password#<link>`. It works **once, for 24 hours**.
  The part after `#` is never sent to the server in the address or a Referer; the page
  reads it, removes it from the address bar and sends it in the request body. The server
  keeps only a SHA-256 fingerprint of it, and the link is shown **once**: it cannot be
  shown again (make a new one instead).
- One open link per person: making a new one stops the old one. **Withdraw Link**
  stops it at once (no "Confirm It Is You" in a normal session: it only takes access
  away; a recovery session must confirm). **Block Person**
  and the person changing their own password in Account Security stop it too.
- **Stop The Current Password Now** (on by default): the current password stops working
  at once, and the person is signed out of every browser (sessions, pending sign-ins and
  trusted browsers end). Off: the current password keeps working until the new one is
  set.
- Setting the new password on the page signs the person out everywhere again and
  forgets their trusted browsers. **It does not sign them in**: they sign in with the new
  password, then their second step.
- **Linked desktop apps stay linked.** Lock one on People if it may be in the wrong
  hands. **Two-step verification, passkeys and security keys are unchanged**: someone
  who lost their second step too needs [Reset Two-Step](#resetting-someones-two-step-verification)
  first. **The Mailcow mailbox password is a separate password** and does not change
  (Reset Password on Administration · Mailcow does that).
- Limits: 10 links per administrator per hour, 3 per person per day (`429
  rate_limited` with `retryAfterSeconds`). The page's two requests (`POST
  /api/v1/set-password/check` and `/set`) use the sign-in limits per client address; a
  link that does not work counts as a failed sign-in, and every reason (used, expired,
  withdrawn, never existed, the person blocked meanwhile) gives the same `404`.
- At the person's next sign-in, a one-time notice says who made the link, when, and
  when and from where the password was set, with "Was this not you? Tell your
  administrator now." If they have passkeys, it says how many and offers **Review My
  Passkeys**.
- Audit log: `account.password_link_made` (who, whom, the reason or "No reason given",
  whether the password was stopped, and how many sessions ended),
  `account.password_link_withdrawn` (with why: withdrawn, a new link, blocked, or their
  own password change), `account.password_set_by_link` (the person, with the client
  address) and `account.password_link_refused` (anonymous, a link that did not work).
  Entries made from the recovery sign-in have `fromRecoverySignIn: true`. The link and
  the password are never recorded or logged.

It works from the [recovery sign-in](#recovery-sign-in) too, but there only for people
who are not administrators, and Withdraw Link then asks "Confirm It Is You"
(the button is greyed with "Not from the recovery sign-in." for an administrator). A
normal session may make a link for another administrator. If the only administrator
forgot their own password, run on the server (it works on the database while the
server is running):

```sh
docker compose exec wemailit wemailit-server make-password-link dana@example.com --reason "forgot password"
```

It prints the link once (with `WEMAILIT_PUBLIC_URL` in front when it is set), with the
actor `server command` in the audit log and no rate limit. `--keep-current-password`
leaves the current password working until the new one is set.

## Sessions

Signing in sets a session cookie (`__Host-wemailit_session`; `HttpOnly`, `Secure`,
`SameSite=Lax`). The server stores only a hash of it.

| | Ends after no activity for | Ends at the latest after |
|---|---|---|
| Normal session | 12 hours | 7 days (1 day through a provider whose groups decide who gets in) |
| Recovery session | 15 minutes | 1 hour |

Each person can have at most 20 sessions; signing in again beyond that ends the
oldest. Signing in replaces the session the browser already had. Signing out ends the
session on the server, not only in the browser. People see their sessions (browser, address,
how they signed in, last activity) in **Account Security** and can sign out one or all
others; the list never contains tokens.

Requests that change something must come from the WeMailIt page itself: the server
checks the `Origin` and `Sec-Fetch-Site` headers and a per-session `X-CSRF-Token`
header.

### Opening Mail Accounts Or Sign-In Methods From Their Address

`https://<server>/settings/mail-accounts` and `https://<server>/settings/sign-in-methods`
open that settings page. Signed out, the sign-in page comes first; once signed in (with
the password, with two-step verification, or with single sign-on) the page asked for
opens instead of Mail, once. The desktop app's **Open In Your Browser** buttons use these
two addresses ([Linking The Desktop App](desktop-server-link.md#your-wemailit-account-settings)).

Only these two exact paths count. The page remembers a page name, never an address, so
nothing in an address can send the browser elsewhere: other paths and other spellings
(a trailing slash, capitals, encoded characters, `//host`, full addresses) open Mail as
before. Only the path is read: a query or a `#…` after one of the two paths is ignored
(the page opens and the address becomes `/`), and what the browser itself tidies before
the page sees it (`/settings/./mail-accounts`, `\` for `/`) is the page as well.

The page name belongs to the sign-in it was asked for. For single sign-on, which leaves
for the provider and comes back to `/`, it is kept in this browser tab; in the tab and in
the page's memory it lasts 30 minutes and is removed once used. Signing out, being signed
out, or starting the sign-in again (for example **Sign Out** on the two-step page) forgets
it, so whoever signs in next in that tab gets Mail. The server itself is unchanged: it
sends nobody to a return address.

## Wrong Passwords and Lockouts

Wrong passwords get the same answer (`401 invalid_credentials`), after the same amount
of work, whether or not the account exists. Every refusal by a limit is
`429 rate_limited` with a `Retry-After` header, and looks the same for real and
unknown email addresses.

| Limit | Value |
|---|---|
| Sign-in attempts per client address | 60 per minute |
| Failed sign-ins per client address | 30 per 15 minutes |
| Failed sign-ins for one email address **from one client address** | after 5 in a row: that address is locked out of that account for 30 seconds, doubling with each further failure up to 15 minutes; forgotten after a day without failures |
| Password checks per email address from addresses that never signed in to it | 20 at once, then one more every 3 minutes (about 20 per hour) |
| Password checks for sign-ins from addresses that never signed in to that account, whole server | 300 per minute |

**Attempts are counted when they start.** The failure limits (the lock for one email
address from one client address, the failed sign-ins per client address, and the
per-account budget) count an attempt as failed **as it starts**, in the same step as
the check, and give it back on success or when the password was never checked. So
parallel requests see each other: with one guess left before a lock, a burst of
parallel guesses gets one check and `429` for the rest. This applies to WeMailIt
password sign-in, recovery sign-in and Mailbox Login. An attempt cut short (for
example the client disconnects) stays counted.

**Email addresses are compared normalised**: case is ignored and a `+tag` before the
`@` is removed, so `Ada+x@Example.com` and `ada@example.com` share one set of limits.

**Locks are per address, so an attacker cannot lock you out.** Wrong passwords from
one place lock out only that place. Someone guessing your password from elsewhere does
not stop you signing in from your usual addresses. A client address that has signed in
to an account successfully is remembered for that account for 30 days (in memory). It
skips the per-account and server-wide limits for that account. It is still subject to
its own lock and the per-address limits.

**Guessing from many addresses is still limited.** Each email address has a slow
budget of password checks for addresses it has not seen before. When it runs out, new
addresses get `429` until it refills. This is recorded in the audit log as
`auth.account_throttled`. The server-wide ceiling stops one botnet from making the
server check thousands of passwords per minute.

What this means in practice: if someone attacks your account from many addresses,
signing in from a new address (say, a new phone network) can be refused for a few
minutes. Signing in from where you signed in before keeps working. The administrator
also has the [recovery sign-in](#recovery-sign-in), which has its own limits.

**Changing your password** (`POST /auth/password`) is limited per person, not per
address. After 5 wrong current passwords in a row, password changes are locked for 30
seconds, doubling up to 15 minutes. Failed sign-ins by others never block it.

**Busy server.** Checking a password takes real work (Argon2id), so the server checks
only a few at a time and keeps a short queue:

| Kind of check | At once | Waiting at most |
|---|---|---|
| Sign-in | 2 | 8 requests |
| Recovery sign-in | 1 | 2 requests |
| Signed-in work: password changes, setup, upgrading old hashes | 1 | 16 requests |

A request that finds its queue full, or waits more than 5 seconds, is answered at once
with `429 rate_limited` and `Retry-After: 2` ("The server is busy"). Each kind has its
own capacity, so a flood of sign-in attempts cannot block recovery sign-ins or password
changes.

IPv6 clients are counted per /64 network and also per /48 network with eight times the
limit, so a client with many /64s cannot multiply its limits.

Counters are kept in memory: they reset when the server restarts (see
[Known limitations](#known-limitations)). Run one WeMailIt server per data directory.

## Recovery Sign-In

If the administrator cannot sign in normally (for example Local Accounts was turned
off and the single sign-on provider is down), use the recovery sign-in: open `/recovery` on the server (for example `https://webmail.example.com/recovery`).
The page asks for the administrator's email address and password. Without a browser,
use the API; the request works like `POST /api/v1/auth/login` (see `api/openapi.json`):

```text
POST /api/v1/auth/recovery   {"email": "...", "password": "..."}
```

- It works **only for administrators**, with their WeMailIt password, and **even when
  Local Accounts is off**.
- With two-step verification on (or required), it asks for the second step too: a
  code or a recovery code (or setting it up). It never trusts the browser. If both
  are lost, see [Resetting Someone's Two-Step Verification](#resetting-someones-two-step-verification).
- It is not linked from the sign-in page; the last step of setup shows the address.
- It gives a short recovery session (15 minutes idle, 1 hour at most), long enough to
  fix the sign-in settings through the administrator settings API (there are no
  settings pages yet).
- It is limited much more strictly: 10 attempts per 15 minutes per client address;
  after 3 failures for an email address from one client address, that address is
  locked for 1 minute, doubling up to 1 hour; each email address has a budget of 10
  checks from addresses it has not seen before, refilling one every 6 minutes.
- Its limits and lock are separate from normal sign-in, and it has its own capacity
  for password checks. So an attacker hammering normal sign-in does not lock it.
  However, an attacker who guesses at the recovery sign-in for your email address can
  slow your use of it from a new address, as described above.
- Every failed attempt, every lockout and every recovery sign-in is recorded in the
  audit log.
- **It cannot change whose mail can be read.** From a recovery session the server
  refuses (`403 forbidden`) changing the Mail Server (including removing it) and
  changing Mailbox Login, except turning Mailbox Login off. It can still repair Local
  Accounts, which is what it is for. To change the Mail Server or Mailbox Login, sign in
  normally afterwards.
- **It cannot change who signs in as whom through single sign-on.** From a recovery
  session the server refuses (`403 forbidden`) every change to single sign-on: turning
  it on or off, adding, changing or removing a provider (issuer, client id, client
  secret, scopes, email claim, administrators group, who gets in, verified email,
  private network, button name), "Allow Administrators", Remove Link for a person,
  Allow Re-Link For All Not Linked and Add Person. Reading the page, the provider check
  (a dry run that saves nothing) and Cancel Re-Link or Cancel of an added person (both
  only take access away) still work. A recovery session that could point the provider
  somewhere else, or let administrators in by single sign-on, could make itself a way
  in as any person. Why refuse rather than ask for the
  password again: the recovery session was opened with that same password moments
  ago, so asking again would prove nothing; a stolen administrator password would
  pass both. Refusing keeps the recovery sign-in, which works even with Local Accounts
  off, from becoming a way to read people's mail.
- **It can recover another person's account.** An administrator can always do this.
  From a recovery session these eight actions work for **another person**, each after
  "Confirm It Is You" (also where a normal session would not
  ask; the recovery sign-in itself does not count as one), never on yourself (`409 conflict`), and each recorded in the audit log with
  `fromRecoverySignIn: true`. The server checks again, inside the change, that you are
  still an administrator.
  - [Reset Two-Step](#resetting-someones-two-step-verification) of their two-step
    verification (`POST /admin/two-step/people/{userId}/reset`, audit `two_step.reset`);
  - [Reset WeMailIt Password](#resetting-someones-wemailit-password) of a person who is
    **not an administrator** (`POST /admin/people/{userId}/password-link`, audit
    `account.password_link_made`; `409 conflict` for an administrator). The panel shows
    only how many desktop apps they have linked, not their names. A link made from a
    recovery session stops working if the person becomes an administrator before it is
    used;
  - **Withdraw Link** of such a person's password link
    (`POST /admin/people/{userId}/password-link/withdraw`, audit
    `account.password_link_withdrawn`), on the same terms: "Confirm It Is You"
    and never for an administrator;
  - **Remove** one of their passkeys or security keys on Administration → People
    (`POST /admin/people/{userId}/passkeys/{keyId}/remove`, audit
    `passkey.removed_by_administrator`);
  - **Unblock** them on Administration → People (`POST /admin/people/{userId}/unblock`,
    audit `person.unblocked`);
  - **Reset Password** for their mailbox on Administration → Mailcow
    (`POST /admin/mailcow/mailboxes/{address}/password-link`, audit
    `mailcow.mailbox.password_link`, and `mailcow.mailbox.sign_in_blocked` when it
    blocks sign-in). Every other Mailcow check still applies (a saved read-write key,
    Allow Changes From WeMailIt on). Only for the mailbox of a WeMailIt person who is
    **not an administrator** (`409 conflict` for another administrator's mailbox, a
    shared mailbox, or a mailbox with no WeMailIt person). Never your own mailbox: your
    own address, any mail account linked to you, and any mail account you have added,
    compared in every form of the domain (`xn--` and non-ASCII are the same mailbox);
  - **Withdraw Link** for such a mailbox
    (`POST /admin/mailcow/mailboxes/{address}/password-link/withdraw`, audit
    `mailcow.mailbox.password_link_withdrawn`), on the same terms as Reset Password. It
    never contacts Mailcow, so it does not need the key or Allow Changes From WeMailIt;
  - **Allow Re-Link** of one person who is **not an administrator** to a single sign-on
    provider
    (`POST /admin/single-sign-on/providers/{providerId}/people/{userId}/allow-relink`,
    audit `sso.relink_allowed`; `409 conflict` for an administrator, even with "Allow
    Administrators" on). **Allow All** stays refused.

  To find the person and the key, a recovery session can also read People, a person's
  panel and a person's keys (`GET /admin/people`, `GET /admin/people/{userId}`,
  `GET /admin/people/{userId}/passkeys`). Everything else about people stays refused:
  Add Person, Block Person, the Mailcow block and allow on People, Devices (reading and
  changing), every other Mailcow change, and your own keys, second
  step and settings as described elsewhere on this page.

  For another administrator, a recovery session cannot make or withdraw a WeMailIt
  password link: sign in normally, or use `wemailit-server make-password-link` on the
  server. Otherwise a recovery session could reset an administrator's second step, set
  their password with a link and sign in as them with none of the recovery limits.

  Know what that proof is worth: when the administrator has no second step, "Confirm It
  Is You" on a recovery session asks for the same WeMailIt password that opened the
  session, so **the administrator's password alone is enough to recover other
  people**. With a second step, it takes the password and two separate second-step
  answers (one to sign in, one to confirm). One "Confirm It Is You" lasts for the rest
  of the recovery session (1 hour at most), for as many actions as are done in that time. And note that **Reset Password makes a
  link that sets a new mailbox password**: whoever holds the link can then sign in to
  that mailbox and read its mail. So the recovery sign-in is no longer only a way back
  in for the administrator; it is a way to recover everyone. Turn two-step verification
  on for every administrator to make this path need more than a password.

## Two-Step Verification

People can add a second step to their sign-in: a 6-digit code from an authenticator
app (TOTP, RFC 6238: SHA-1, 6 digits, 30-second steps, the codes of the step before and
after are accepted too), or one of ten single-use recovery codes. There are no text
message or email codes. A passkey or security key can also be the second step: see
[Passkeys And Security Keys](#passkeys-and-security-keys). How it looks for people:
[Signing In](signing-in.md#two-step-verification).

### Policy And Settings

In the web client, **Administration** (menu under your initials) has a
**Two-Step Verification** page; the API is `GET`/`PUT /api/v1/admin/two-step`.

| Setting | Default | Meaning |
|---|---|---|
| **Require Two-Step Verification** | Optional | Who must set it up: `administrators_only`, `everyone`, or `optional` (anyone may turn it on). Also in the sign-in settings as `localAccounts.twoStepPolicy`. |
| Ask after Mailbox Login | On | Ask for the code after a mailbox password. Off: Mail Account sign-ins skip the second step, and the policy does not apply to them. |
| Trust This Browser For 30 Days | Allowed | Lets people skip the code in one browser for 30 days. Turning it off forgets every trusted browser at once. |

People with two-step verification are always asked after a WeMailIt password and on the
recovery sign-in, and **never after single sign-on**: the identity provider asks its own.
A stricter policy takes effect at each person's **next sign-in**: they must set it up
before they get a session (there is no grace period). Sessions already open are not
ended. Making the policy or these settings looser asks "Confirm It Is You"; making them stricter
does not. Changes are recorded in the audit log (`settings.two_step.updated`, with the
policy before and after). People cannot turn it off while the policy requires it for them.

**Servers set up before this was optional.** Administrators Only used to be the default. On
a server where nobody saved these settings after First Time Setup, the update changes
Administrators Only to Optional. The page then shows **Two-Step Verification Is Now
Optional** with **Require It For Administrators**, until somebody saves the settings, and
the audit log has `settings.two_step.updated` made by the update. A rule somebody saved
stays as it is, and nobody's own two-step verification is turned off.

The page lists everyone with how they sign in, whether it is on, whether it is
required, and the last reset.

### Resetting Someone's Two-Step Verification

When someone lost both their phone and their recovery codes, any administrator can
reset them, including another administrator, but not themselves. **Reset Two-Step** (or `POST
/api/v1/admin/two-step/people/{userId}/reset` with an optional `reason`) turns it off,
deletes their authenticator secret, recovery codes and trusted browsers, and signs
them out everywhere. If the policy requires it, they set it up again at their next
sign-in. It asks "Confirm It Is You" and is recorded in the audit log
(`two_step.reset`: who, whom, the reason, and `fromRecoverySignIn`).

An administrator can always recover another person's account, so Reset Two-Step also works
from the [recovery sign-in](#recovery-sign-in). The audit entry then has
`fromRecoverySignIn: true`.

If the only administrator is locked out, run on the server (it works on the data
directory while the server is running):

```sh
docker compose exec wemailit wemailit-server reset-two-step dana@example.com --reason "lost phone"
```

It does the same as a reset, with the actor `server command` in the audit log. It
needs no master key. Then sign in with the password (on `/recovery` if Local
Accounts is off) and set it up again.

### What Is Stored, And How

| What | Stored as |
|---|---|
| Authenticator secret (160 random bits) | AES-256-GCM with the master key; the associated data names the person, so a secret cannot be moved to another person's row. Shown once, as the setup key and QR code, and never returned again. A secret that is not confirmed with a code expires (15 minutes) and never passes a sign-in. |
| Last accepted time step | Per person; a code of that step or earlier is refused as "already used". |
| Recovery codes (10 × 50 random bits, `XXXXX-XXXXX`) | HMAC-SHA256 with a random server key (itself encrypted with the master key) and the person's id. A fast keyed hash is enough: the codes are random, not chosen by people, so there is nothing to guess offline without the key. Each is deleted when used; **Make New Codes** replaces all. |
| Trusted browser | A 256-bit random token in its own cookie (`__Host-wemailit_trusted`, `HttpOnly`, `Secure`, `SameSite=Strict`), stored as SHA-256 with the person, browser name and a fixed 30-day end. At most 10 per person. It replaces only the code, only for that person, and only while the administrator allows it; never on the recovery sign-in. Forgotten on password change, on reset, when it is turned on or off, and when the authenticator app is replaced. |
| Pending sign-in | A 256-bit token in its own cookie (`__Host-wemailit_pending`, `SameSite=Strict`), stored as SHA-256, for 5 minutes (15 while setting it up). It is not a session: it opens nothing but the second step. |

### Sign-In With Two Steps

1. The password is checked as before (same throttles, same uniform answer).
2. If a second step is needed, the answer is `202` with a pending sign-in, and no
   session exists yet. For Mailbox Login, the mailbox is not added and its password is
   not stored until the second step is done: it waits in server memory (lost on
   restart, so the person simply signs in again).
3. The code, a recovery code, or (when required) setting it up opens the session,
   with a new token. The session records the second step separately from how the
   password was checked. A session already open in that browser stays until then,
   and is replaced only when the new one opens.

**Turning it on**, at a sign-in or from Account Security, and **replacing the app**
end every other session and every other pending sign-in of that person, and forget
their trusted browsers: whatever was signed in before the second step existed (or
with the old app) has to sign in again.

A sign-in that can no longer finish (it ended or expired meanwhile, or, for Mailbox
Login, the server that checks the passwords changed) is refused before the code or
recovery code is checked, so the code is not used up and no attempt is counted.

Codes and recovery codes share one lock per **account**: after 5 wrong in a row it
waits 30 seconds, doubling up to 15 minutes. Each attempt is counted before the code
is checked, so parallel guesses do not get extra tries. Someone who does not know the
password cannot reach this lock, so it cannot be used to lock people out. "Already
used" codes count as wrong. Locks are recorded in the audit log (`two_step.locked`).

### Confirm It Is You

Some changes ask "Confirm It Is You" (`403 confirm_required`) unless you signed in or
confirmed **in the last 8 hours** in this browser. One confirmation is enough for all of
them. It belongs to the session, so another browser asks for its own.

**What asks:**

- opening somebody else's mail or account: Link To Me, giving people a shared mailbox,
  connecting someone's mailbox, making an app password or turning one on, resetting a
  password or two-step verification, allowing a re-link;
- how you sign in: turning on two-step verification, adding or removing a passkey or
  security key, unlinking a single sign-on provider;
- who can sign in at all: sign-in providers and their groups, the mail server, the Mailcow
  connection and allowing changes there, making the two-step rules looser.

**What does not ask:** everyday Mailcow work (mailboxes, aliases, storage, access by
protocol, blocking and allowing sign-in, quarantine, queue), taking access away (Block
Person, unlinking, stopping sharing, turning off an app password, withdrawing a password
link, removing someone's key or link, signing out browsers), linking your own mailbox,
unblocking someone, adding a person for single sign-on, and making a rule stricter. From
the [recovery sign-in](#recovery-sign-in) more of these ask: every change of the two-step
rules, unblocking someone, removing someone's key and withdrawing a password link. Adding a
mailbox asks only when an earlier attempt already added it, because its link then sets the
password of a mailbox that exists.

**Your own authenticator app.** Replacing it, turning two-step verification off and making
new recovery codes ask for a code from the app, or a recovery code, typed within the last
**5 minutes** (`403 confirm_code_required`). Nothing else counts there, so a computer left
signed in cannot take the app away from you.

**When signing in counts.** Signing in counts for 8 hours, except:

- when the code was skipped because the browser is trusted;
- on the recovery sign-in;
- on a Mail Account sign-in of someone who also has a WeMailIt password (the mailbox
  password alone does not stand for them, also when they set up two-step verification in
  that same sign-in);
- after single sign-on, the 8 hours start when the provider says you signed in **there**. If
  you signed in at the provider this morning, that time counts, not when you opened
  WeMailIt. A provider that does not say when (Google) does not count.

After that, what confirms depends on the session (`POST /api/v1/account/confirm`, or
`POST /api/v1/account/confirm/provider`):

| | Confirms with |
|---|---|
| Single sign-on session | Signing in again at the provider; with two-step verification on, a code too |
| Two-step verification on (any other session) | A code from the app, or a recovery code (used up). Never the password alone. |
| Off; WeMailIt or recovery session | The WeMailIt password |
| Off; Mail Account session of someone who also has a WeMailIt password | The WeMailIt password |
| Off; Mail Account session, no WeMailIt password | The mailbox password (checked by the mail server that checked it at sign-in) |
| Off; signed in with Google | A passkey or security key; without one it cannot confirm (`409 conflict`) |

One of your passkeys or security keys confirms too, where you have one.

**At the provider.** The dialog opens the provider in a small window (a new tab on a
phone). The page behind stays as it is and carries on by itself when you are done. It
counts only when the same person signed in, at the same provider, in the same browser, and
**after** the dialog was opened: WeMailIt checks the time the provider reports
(`auth_time`). If the provider let you through without asking, sign out there and try
again. Whoever is no longer in the group that may use WeMailIt cannot confirm and is signed
out, and whoever left the administrators group loses the role it gave, as at a sign-in.

**Relies on the provider.** WeMailIt can only check the time the provider reports. Authentik
takes it from its own record of the sign-in; where it finds none, it reports the present
moment, and a session left open there would then count as new, for a confirmation and for
the 8 hours after an ordinary sign-in.

Linking a single sign-on provider does not use this confirmation: its request
carries the WeMailIt password, and the code when two-step verification is on (see
[Linking Single Sign-On Yourself](#linking-single-sign-on-yourself)).

### Password Changes And Mailbox Passwords

Changing a WeMailIt password ends every other session and pending sign-in and forgets
the trusted browsers; the new session for the browser that changed it keeps its second
step. When the mail server rejects a stored mailbox password ("password rejected"),
the person's Mail Account sessions from before it end as before; their pending
sign-ins end with them, and two-step verification itself is not changed.

## Passkeys And Security Keys

Available in the **web client**. The desktop app shows nothing about passkeys; it links
and signs in again through the server's sign-in page in the browser, where a passkey
works like anywhere else.

A **passkey** lets someone sign in with their phone, this computer's Windows Hello or
Touch ID, a password manager, or a USB key, by fingerprint, face or PIN, instead of a
password. A **security key** is the same kind of key used only as the **second step**
after a password, a mailbox password or single sign-on. Both are checked by the
browser's own window; WeMailIt never draws a fake prompt.

### What It Needs

- WeMailIt reached at an **https** address, set in `WEMAILIT_PUBLIC_URL`. Passkeys
  belong to that address: a key made for one address does not work at another. Without
  an https address nobody can add or use keys, and the administrator's page says so.
- A browser with passkeys (current Edge, Chrome, Firefox or Safari). In a browser
  without them, the sign-in page simply does not show the button, and Sign-In Methods
  says why keys cannot be added there.

### Who Gets What

| How the person signs in | What they can add | What it does |
|---|---|---|
| WeMailIt password (signed in with it, or with one of their passkeys) | **Add A Passkey** or **Add A Security Key** | Signs them in by itself, and works as their second step |
| WeMailIt password, but signed in with a mailbox password or single sign-on this time | **Add A Second-Step Key** | Second step only: a key added from another sign-in must not outlast that access |
| Mailbox password only (Mail Account) | **Add A Security Key** | Second step only. It never signs in by itself, so changing the mailbox password always closes every way in |
| Single sign-on only | **Add A Security Key** | Second step only, once WeMailIt asks for a second step after single sign-on. If the provider offers passkeys, they work through **Sign In With** the provider |

Keys are added, renamed and removed on **Settings → Sign-In Methods**, in the
**Passkeys And Security Keys** card (Account Security points there). Each key shows its
name, **Passkey** or **Security Key**, **Signs In** or **Second Step Only**, when it was
added and last used, and whether it is synced to the person's other devices. A key
used only as a second step is never called a passkey. Up to 10 keys per person; a name
has at most 64 characters. No key's id or public key is ever shown.

### Signing In With A Passkey

The sign-in page shows **Sign In With A Passkey** when the server offers passkeys and
the browser has them. No address is asked first: the passkey says whose account it is.
Where the browser offers it, passkeys also appear in the email field's suggestions.

- A passkey sign-in counts as **both steps**, because the key itself checked the
  fingerprint, face or PIN. If two-step verification is required and was not on yet,
  it is turned on and the person saves new recovery codes before mail opens.
- Every refusal reads the same: "This passkey cannot sign you in to WeMailIt. Sign in
  another way, or ask your administrator." (unknown, removed or paused key, a key of a
  person who is blocked or has no WeMailIt password, a second-step-only key). Refusals
  share the sign-in throttle for the browser's address.
- Closing the browser's window says "No passkey was used"; waiting too long (5 minutes)
  says "That took too long". Neither counts as a failed sign-in.
- Opening WeMailIt at another address than the one passkeys belong to says which
  address to use.

### A Key As The Second Step

After the first step, a person with a usable key is offered **Use Security Key** first,
with **Use A Code Instead** (when they have an authenticator app) and **Use A Recovery
Code**. The page remembers which one the person used last in this browser. A key that is
not on their account is refused and counts with wrong codes (the same lock). The
recovery sign-in (`/recovery`) accepts a key as the second step too.

- **First key at sign-in:** when two-step verification must be set up, the person can
  choose **Use A Security Key Or Passkey** instead of an authenticator app. That key is
  a second step only. Then they save their recovery codes.
- **No usable key:** if none of their keys can be used (made for an old address, paused,
  or security keys turned off by the administrator) and they have no authenticator
  app, the page asks for a recovery code and says why. Two-step verification stays on.

### Adding, Removing And Replacing

- **Confirm It Is You first.** Adding a key adds a way into the account, so it asks unless
  you signed in or confirmed within the last 8 hours (see
  [Confirm It Is You](#confirm-it-is-you)).
- **The first key** of someone without two-step verification turns it on: they save
  ten new recovery codes, and their other sessions are signed out.
- **Remove** ends every session the key signed in, or where it was the second step. If
  the key is the person's only second step, the dialog says only a recovery code will
  pass the second step afterwards, and how many are left. With no recovery codes left,
  removing it is refused; **Replace With A New Key** adds the new key and removes the old
  one when the new one is saved.
- **Rename** needs no confirmation.
- **Turn Off Two-Step Verification** removes keys that only work as a second step. Keys
  that sign in are kept unless **Also Remove My Passkeys** is ticked.
- **After a password change**, the person's keys are listed right away: someone who knew
  the old password could have added one. They keep the ones they recognise and remove
  the rest (once, within 15 minutes of the change, from the session the change opened).

### Lost Keys

- With other keys: sign in with another one and remove the lost key on Sign-In Methods.
- WeMailIt password person: sign in with the password, then the second step (an app code
  or a recovery code), and remove the lost key.
- Keys are the only second step and the recovery codes are gone too: an administrator
  can remove the key for them, or reset their two-step verification.

Someone who finds a device cannot use its key without the fingerprint, face or PIN:
WeMailIt requires that check for every key.

### For Administrators

**Administration → Two-Step Verification** has a **Passkeys And Security Keys** card:

- The address keys belong to and how many people have how many keys.
- **Sign In With A Passkey** (On/Off): off ends the sessions passkeys opened and keeps
  every key.
- **Security Keys As A Second Step** (On/Off): off never turns anyone's two-step
  verification off. When some people have only keys as their second step, a dialog
  says how many, and how many of them have no recovery codes left (they would need a
  reset), and asks for a tick before turning it off.
- A notice when WeMailIt's address changed and some keys were made for the old one, and
  a notice when there is no https address.
- Turning a switch on asks Confirm It Is You; every change is recorded in the audit log. Passkeys that sign in
  belong to the WeMailIt password: turning **Local Accounts** off on Single Sign-On stops
  them too and ends their sessions.
- The recovery sign-in can read this card but not change it. From it, these are refused
  with `403 forbidden`, before anything else is checked: adding, renaming or removing
  your own keys; the review after a password change; and **Also Remove My Passkeys**
  when turning two-step verification off. The web hides the review and the tick box
  there.
- **Reset** of another person's two-step verification, reading another person's keys
  and **Remove** of one of them are allowed from the recovery sign-in: an administrator
  can always recover another person's account. They still need an administrator and, from
  the recovery sign-in, Confirm It Is You, and they never work on yourself (`409
  conflict`). The audit entry has `fromRecoverySignIn`. On People, the recovery sign-in
  does not offer Remove on your own keys.
- What the recovery sign-in can still do: change your password (no review is offered;
  your keys stay and can be checked after a normal sign-in), set up a second step, and
  turn your own two-step verification off where the policy allows it. Turning it off removes your second-step-only
  keys there too, as it always does (passkeys that sign you in stay).

**Administration → People** shows a **Passkey** tag in the sign-in column, and a
person's panel lists their keys, including removed ones with when, by whom and why (in
plain words when the person removed or replaced it, or it went with a password change, a
reset or turning two-step verification off).
**Remove** (per key, with an optional reason of up to 200
characters) ends every session where the key was the first or second step. A blank
reason is recorded as "No reason given". **Reset** on the Two-Step Verification page now
also removes all of the person's passkeys and security keys and lists them first; so
does `wemailit-server reset-two-step`. Reset works on the recovery sign-in too (see
above); the command line is unchanged.

The API: `/api/v1/auth/passkey/begin` and `/finish` (sign-in),
`/api/v1/auth/two-step/security-key/begin` and `/finish` (second step),
`/api/v1/account/passkeys` (list, register, rename, remove, the review after a password
change), `/api/v1/account/confirm/passkey/begin` and `/finish`, and
`/api/v1/admin/passkeys` (settings; `PUT` takes only the switch that changes, and one
left out keeps its value), and `/api/v1/admin/people/{userId}/passkeys` (a person's keys,
and `/{keyId}/remove` with the reason).

## Administrator Settings and Audit Log

Administrators can read and change the general settings, the sign-in methods and the
mail server under `/api/v1/admin/settings/...`, and read the audit log at
`/api/v1/admin/audit-log`. Changes are checked with the same rules as setup.
Administration → General has one of the general settings so far: **Send And Wake Mail
While People Are Signed Out** (see [Send Later And Snooze](send-later-snooze.md#the-administrators-switch));
saving the general settings without it keeps its value. A changed or reset WeMailIt
password, a recovery sign-in, a password link or two-step reset made by an administrator,
Sign Out Everywhere and a replaced mailbox password hold the person's scheduled messages
**For Their Check** (see [Send Later And Snooze](send-later-snooze.md#send-later)).

The single sign-on people and re-link permissions are under
`/api/v1/admin/single-sign-on` (administrators only): `GET` lists each provider
(never its client secret, and no subjects) with its people; `POST
.../providers/{providerId}/people/{userId}/allow-relink` and `POST
.../providers/{providerId}/allow-relink-all` need "Confirm It Is You" (the
second skips people it cannot apply to and answers how many were allowed and left
out); `POST .../people/{userId}/cancel-relink` needs none. One provider is changed with
`PUT .../providers/{providerId}` (checked first, without saving, with `POST
.../providers/{providerId}/check`) and removed with `POST .../providers/{providerId}/remove`;
`POST .../people/{userId}/remove-link` removes one link; `POST
.../providers/{providerId}/invitations` adds a person and `POST
.../invitations/{invitationId}/cancel` cancels that. Changing who can get in and
removing a provider need "Confirm It Is You"; the check, the cancellations, removing a
link and adding a person do not, as described in
[Change Provider](#change-provider), [Removing a Link](#removing-a-link) and
[Adding People](#adding-people). The web client shows them on the
[Single Sign-On page](#the-single-sign-on-page).

**Secrets are write-only.** The SSO client secrets and the Mailcow API key are never
sent back; the settings only say whether one is set (`clientSecretSet`,
`apiKeySet`). To keep a secret, leave it out of the update; to replace it, send the new
value; to remove the Mailcow API key, send `null`.

**Changing where a secret is sent requires the secret again.** If you change an SSO
provider's issuer URL, or the Mailcow host, the stored secret would otherwise be sent to
the new address. So the update must include the secret again (or, for the Mailcow key,
`null`). Otherwise it is refused with `422` naming the field (`clientSecret` or
`apiKey`, code `resend_required`). The audit log records the change
(`issuerChanged`, `hostChanged`).

**Host names.** Mail server host names are lowercased, and a trailing dot is removed;
IP addresses are written in their standard form. Names that look like numbers but are
not valid addresses (for example `0x7f.1` or `127.1`) are refused. The mail engine also
checks every address it connects to (its connection policy refuses loopback, private
and other internal addresses unless allowed), so a host name that resolves to an
internal address is stopped there.

**Turning a sign-in method off ends its sessions.** Turning Local Accounts off ends
every session signed in with a WeMailIt password. The same applies to Mailbox Login,
and to Single Sign-On or one removed SSO provider. Changing an SSO provider's issuer or
client id ends every single sign-on session and deletes that provider's identity links
until an administrator allows those people to re-link (see
[Changing a Provider](#changing-a-provider)). Two kinds of session are kept:
recovery sessions, and the session of the administrator making the change, except when
removing a provider ends the administrator's own session from that provider. The
number of sessions ended is in the audit entry (`sessionsRevoked`).

**Recovery sessions cannot change providers.** A recovery session cannot add, change
or remove a provider, turn single sign-on on or off, change "Allow Administrators",
remove a link, add people or allow everyone to re-link (`403 forbidden`); it can allow
one person who is not an administrator to re-link. Sign in normally (with Local
Accounts, or with a provider that still works) to repair a provider. See
[Recovery Sign-In](#recovery-sign-in).

The audit log records: setup code accepted or replaced, setup completed, sign-ins,
recovery sign-ins and failures, lockouts, account budget refusals, password changes,
settings changes, two-step verification turned on, off or reset, recovery codes used
or replaced, code locks, "Confirm It Is You", sessions signed out from Account
Security, single sign-on re-link allowed, cancelled and used, single sign-on providers
changed or removed, links removed, people added, cancelled and joined, and re-encryption
after a key change. It never contains passwords,
secrets or tokens.

Events caused by requests without a session (failed recovery sign-ins, lockouts) have
the actor `anonymous`. What the request named, such as the typed email address, is kept
in `details.target`. Control characters are replaced by `?` and the text is cut to 100
characters. Repeats of the same event for the same target within 15 minutes update one
entry (`details.count`, `details.lastAt`, `details.lastClientIp`) instead of adding
new ones.

The audit log is kept within limits, checked on every write and at start:

| Variable | Default | Meaning |
|---|---|---|
| `WEMAILIT_AUDIT_MAX_ROWS` | `100000` | Most entries kept (at least `1000`); the oldest are deleted first. Anonymous entries may use at most half, so they cannot push out administrator actions. |
| `WEMAILIT_AUDIT_RETENTION_DAYS` | `365` | Entries older than this are deleted; `0` keeps entries until the row limit is reached |

## Behind a Reverse Proxy

Run WeMailIt behind a reverse proxy that terminates TLS. Then:

- Set `WEMAILIT_PUBLIC_URL` to the address people use, e.g.
  `https://webmail.example.com`. Unsafe requests must come from exactly this origin.
  Without it, the server compares the `Origin` header with the `Host` header, so the
  proxy must pass `Host` through unchanged.
- Set `WEMAILIT_TRUSTED_PROXIES` to the proxy's address (or CIDR range) so the server
  uses the client address from `X-Forwarded-For` for rate limits and the audit log.
  Without it, `X-Forwarded-For` is ignored and every request seems to come from the
  proxy, so all clients share one set of per-address limits. One attacker could then
  use them up for everyone.

The server protects against getting this wrong:

- With an `https://` `WEMAILIT_PUBLIC_URL` and no `WEMAILIT_TRUSTED_PROXIES`, it
  **refuses to start**. An https public URL means TLS ends at a proxy, and every
  supported setup has one, so this combination is always a mistake. The local quick
  start (no public URL) and `http://` development URLs are not affected.
- Listening on a non-loopback address without trusted proxies logs a warning at start.
- The first request that arrives from a private or loopback address with a forwarding
  header (`X-Forwarded-For`, `Forwarded`, `X-Real-IP`), while that address is not
  trusted, logs one warning naming the address.
- Each trusted range that covers a whole private block or more (IPv4 `/16` or
  shorter, IPv6 `/48` or shorter) logs a warning at start.

The `compose.yaml` in the repository trusts exactly `10.252.57.1`, the gateway of its
own `wemailit` network, which is where a reverse proxy on the same machine connecting
to `127.0.0.1:8080` arrives from. Other layouts are in
[Install: Reverse Proxy Layouts](install.md#reverse-proxy-layouts).

The cookies are `Secure` and the server sends `Strict-Transport-Security`, so the site
must be served over `https://`. Chrome, Edge and Firefox also accept these cookies on
`http://localhost` and `http://127.0.0.1`; Safari does not. Unsafe requests with an
`http://` `Origin` are refused, except from `localhost` and loopback addresses (or
with `WEMAILIT_INSECURE_DEV_COOKIES`); the scheme, host and port must all match.

## Configuration

| Variable | Default | Meaning |
|---|---|---|
| `WEMAILIT_DATA_DIR` | `data` (`/var/lib/wemailit` in the image) | Generated master key, and the old `server.db` and `mail.db` of an earlier version until they are imported (the data itself is in PostgreSQL, see [Install: Database](install.md#database)) |
| `WEMAILIT_SECRET_KEY` | unset | Master key: base64 of 32 random bytes |
| `WEMAILIT_SECRET_KEY_FILE` | unset | File containing the master key (e.g. a Docker secret). Set this or `WEMAILIT_SECRET_KEY`, not both. |
| `WEMAILIT_SECRET_KEY_PREVIOUS` | unset | Older master keys, comma-separated, used only to decrypt during a key change |
| `WEMAILIT_SECRET_KEY_PREVIOUS_FILE` | unset | File with older master keys, one per line |
| `WEMAILIT_PUBLIC_URL` | unset | Public origin, e.g. `https://webmail.example.com` |
| `WEMAILIT_TRUSTED_PROXIES` | unset (set in `compose.yaml`) | Comma-separated proxy IP addresses or CIDR ranges. Required with an `https://` public URL. |
| `WEMAILIT_AUDIT_MAX_ROWS` | `100000` | Audit log size limit; see [above](#administrator-settings-and-audit-log) |
| `WEMAILIT_AUDIT_RETENTION_DAYS` | `365` | Audit log retention; `0` = no age limit |
| `WEMAILIT_MAILBOX_LOGIN_CONCURRENCY` | `4` | Mailbox Login password checks running at once, server-wide (1–64) |
| `WEMAILIT_SSO_MAX_PEOPLE` | `1000` | Most people Single Sign-On creates (1–1000000); see [Who Gets Signed In](#who-gets-signed-in) |
| `WEMAILIT_MAIL_*` | see [Install](install.md#mail-limits) | Mail engine limits |
| `WEMAILIT_INSECURE_DEV_COOKIES` | `false` | **Local development only.** Drops `Secure` from cookies (and the `__Host-` prefix) and turns off HSTS so sign-in works over plain `http://` on another host name. Never set it on a server others use. |

The other variables (`WEMAILIT_BIND`, `WEMAILIT_WEB_DIR`, `WEMAILIT_LOG`,
`WEMAILIT_LOG_FORMAT`) are listed in [Install](install.md#configuration). There is no
setting to turn off CSRF checks, rate limits or password rules.

### The Master Key

The master key encrypts the stored secrets (SSO client secrets, the Mailcow API key,
mailbox passwords) with AES-256-GCM, and keys the setup code hash and the CSRF tokens. If no key is
configured, the server generates one on first start and saves it as
`<data dir>/secret.key` (readable only by the server's user on Linux), and logs a
warning saying so.

To generate a key yourself: `openssl rand -base64 32`.

**Changing the key.** Set the new key as `WEMAILIT_SECRET_KEY` (or `_FILE`) and the old
one as `WEMAILIT_SECRET_KEY_PREVIOUS` (or `_FILE`), and restart. The server
re-encrypts every stored secret with the new key and records this in the audit log.
After that the old key is no longer needed; remove it at the next restart. People stay
signed in, but pages that were open before the restart must be reloaded, because the
CSRF tokens are derived from the key.

If the server finds a secret encrypted with a key it does not have, it refuses to start
instead of losing the secret. Restore the right key, or remove the data directory and
set up again.

## Data and Backups

The server's own data is in PostgreSQL (schema `server`): setup state, users, password
hashes, session hashes, single sign-on identity links (provider, issuer, client id,
subject), settings, encrypted secrets (including mailbox passwords) and the audit log.
The mail engine's data (each person's mail accounts, folders, message headers, cached
message text, contacts and calendars; no passwords) is in the same database, in the
schema `mail`. See [Install: Database](install.md#database).

The data directory contains:

| File | Contents |
|---|---|
| `secret.key` | The generated master key, if you did not configure one |
| `server.db`, `mail.db` | Only after an upgrade from a version without PostgreSQL, until the server has imported them at its next start (see [Install: Upgrading To PostgreSQL](install.md#upgrading-to-postgresql)) |
| `*.imported-<time>` | The old `server.db` and `mail.db`, renamed once imported. Never deleted by WeMailIt; they still hold password hashes, encrypted secrets and cached mail, so delete them yourself once satisfied. |
| `.gitignore` | Created with a new data directory so it is never committed by accident |

**Back up the database and the key together.** The database alone is useless for the
encrypted secrets, and anyone with both can decrypt them, so keep backups as private
as the server. The database also holds people's mail, so protect its backups like the
mail server's. If you configure the key through `WEMAILIT_SECRET_KEY[_FILE]`, back up
that key separately. The commands (`pg_dump` of the database, a copy of the data
volume) are in [Install: Data And Backups](install.md#data-and-backups).

With Docker Compose the database lives in the named volume `wemailit-db` and the data
directory in `wemailit-data`. The WeMailIt container's filesystem is otherwise
read-only.

## Known Limitations

- **A person cannot be disabled from the Single Sign-On page.** Remove Link ends one
  wrong link and its sessions, but the person stays able to sign in another way they
  have. A re-link still waiting for its second step is stopped by cancelling the
  permission.
- **People unlinked before re-linking existed** may not be listed for re-link (see
  [Re-Linking People](#re-linking-people)), and there is no way yet to link an existing
  person to a provider identity by hand.
- **An added person's first sign-in holds the invitation while its second step is
  open** (see [Adding People](#adding-people)): another account at the provider with
  the same verified address is refused until that sign-in is finished, cancelled or
  expired (at most 15 minutes). A provisional person counts towards
  `WEMAILIT_SSO_MAX_PEOPLE` while it exists.
- **The Change Provider form edits one provider.** Adding another provider is not on the
  page (see [Not Available Yet](#not-available-yet)).
- **A Mailbox Login sign-in waiting for its second step keeps the mailbox password in
  memory** (at most 1000 such sign-ins) so that nothing is stored before the second
  step. It is dropped (and its memory wiped) when the sign-in finishes, fails, is
  cancelled, or is ended by a password change, a reset, turning two-step verification
  on, or an administrator's settings change; a sign-in that simply expires is swept
  within a minute. A restart drops it too: the mailbox is then not added automatically
  for that sign-in; signing in again adds it.
- **Rate limit state resets on restart.** Locks, budgets, counters and remembered
  client addresses are kept in memory. Restarting the server clears them, so an
  attacker who can make the server restart gets a fresh set of attempts. Each table
  is capped at 100 000 entries; when one is full, expired entries are removed first,
  then those closest to expiring.
- **Someone who can write to the database can roll back a secret.** Secrets are
  encrypted and tied to their name, but not to a version. Someone with write access to
  the server's database but without the key can replace a secret with an older encrypted value
  of the same secret (for example from a backup). The server cannot tell. Protect the
  database as carefully as the key.
- **A key passed as an environment variable stays in the process environment.** With
  `WEMAILIT_SECRET_KEY` (or `_PREVIOUS`), the key remains readable to anyone who can
  inspect the process (for example `/proc/<pid>/environ` as the same user, or
  `docker inspect`). Prefer `WEMAILIT_SECRET_KEY_FILE` with a Docker secret or a file
  readable only by the server's user.

- **A deleted or disabled person's mail stays in the mail store.** Their stored mailbox
  passwords are deleted at once, so nothing more is fetched, but the mail already
  synced is not purged from the schema `mail` yet.
- **Mail from an earlier Mail Server stays in the mail store.** After the Mail Server (or
  the server that checks Mailbox Login passwords) changes, accounts at the old server
  stop syncing and are hidden from Mailbox Login sessions checked elsewhere, but their
  synced mail is not purged yet.

## Not Available Yet

- Pages in the web UI for the language and theme defaults, the sign-in methods, the mail server
  and the audit log (use the administrator settings API). Administration has pages for
  People, Devices, Two-Step Verification, Single Sign-On and Mailcow; Settings has
  Account Security, Mail Accounts and Sign-In Methods.
- On the Single Sign-On page: **Add Another Provider** (a second provider is added
  through the administrator settings API). It is not shown yet.
- Mail for people signed in with Single Sign-On without their mailbox password when the mail
  server is not a connected Mailcow (see [Linking Your Own Mailbox](#linking-your-own-mailbox)).
- More than one mailbox of your own. Shared mailboxes an administrator gave you are added
  with **Add Another Mailbox** (see [Shared Mailboxes](install.md#shared-mailboxes)), and
  administrators can open more with [Link To Me](install.md#link-to-me).
- An administrator linking another person to a single sign-on identity by hand (people
  link themselves, see [Linking Single Sign-On Yourself](#linking-single-sign-on-yourself);
  administrators can re-link people whose link was removed, see
  [Re-Linking People](#re-linking-people)). Adding
  someone new in advance works for providers set to "Only People An Administrator Has
  Added" (see [Adding People](#adding-people)).
- Using the administrator group from the provider (the setting is stored only).
- "Confirm It Is You" by signing in with Google again: Google does not say when somebody
  signed in. People who use Google confirm with a passkey or a code.
- Adding mail accounts yourself other than your own mailbox at the Mail Server (see
  [Linking Your Own Mailbox](#linking-your-own-mailbox)).
- Passkeys and security keys in the desktop app. They work in the web client (see
  [Passkeys And Security Keys](#passkeys-and-security-keys)); the desktop app links and
  signs in again through the server's page in the browser, where a passkey works.
- Self-registration, and adding more users through the web
  (people who use Mailbox Login are created when they first sign in).
