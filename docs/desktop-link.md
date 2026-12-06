# Linking The Desktop App To A Server

This is the contract between the WeMailIt desktop app and a WeMailIt server for
linked desktop apps (design/mockups/people-and-devices.html, decisions 13 to 19).
Both sides are built: the server in `crates/wemailit-server/src/api/devices.rs`
and `store/people.rs`, the desktop app in `apps/desktop/src-tauri/src/server_link/`
(see [The Desktop App's Side](#the-desktop-apps-side)). The exact shapes are in
`api/openapi.json` under the `devices` tag.

All API paths below are relative to the API prefix `/api/v1` (so the app sends
`POST <server>/api/v1/device-links`). `linkPath` is the exception: it is a page of
the web client at the server's root (`<server>/link-device?request=…`).

## What Linking Means

A linked app belongs to one person on one server. The server can tell it to
lock (the mail stays on the computer, locked) or to unlink (the app goes back to
standalone use and keeps its mail and mail accounts). The server never deletes
mail on the computer, and it cannot reach an app that stays offline or is
installed again as standalone: the app locks itself after the offline limit.

## 1. Ask To Link

```
POST /device-links
{ "deviceName": "PERSON-DESK", "platform": "Windows 11", "appVersion": "0.9.0" }
```

Public, limited per client address (10 in 15 minutes, `429 rate_limited` with
`Retry-After`; `POST /device/sign-in-requests` counts against the same budget).
Each text is required, at most 64 characters (32 for `appVersion`) and without
control characters (`422 validation_failed`). Fields the server does not know
are ignored, so a newer app can send more.

`201` answers:

| Field | Meaning |
|---|---|
| `requestId` | The request id |
| `pollToken` | Secret, shown only here: send it back when polling. The server stores only its SHA-256 |
| `code` | Six characters as `XXX-XXX`. Show it large in the app: the person types it in the browser. The browser is never told it |
| `expiresAt` | Unix seconds; the request lasts 10 minutes. For display only: the computer's clock may differ from the server's |
| `expiresInSeconds` | How many seconds the request has left (600 when new). The app counts this down on its own monotonic clock, so a clock set wrong neither ends the request early nor keeps it longer |
| `linkPath` | The page to open, below the server address: `/link-device?request=<requestId>` |
| `pollSeconds` | How often to poll (3) |

The code is not stored: it is derived from the poll token's hash with the
server's key, so it matches that request only and cannot be read from the
database. It appears in no answer to the browser, no log and no audit row. A
key rotation within the 10 minutes changes the code: the person then starts
again in the app.

## 2. The Person Approves In The Browser

The app opens `<server>/link-device?request=<requestId>` in the system browser
and shows the code. The person signs in there as usual (password, two-step,
single sign-on; the app never sees the WeMailIt password), types the code the
app shows into **Code From Your App** and presses **Link This App**, or
**Cancel**. The page never shows the code, so a link page someone else sent
cannot link anything without the code on the person's own screen (the owner
approved this change to decision 18 on 2026-11-30; before, the page showed the
code to compare). The page also says plainly: "Only continue if you started
this on your own computer just now. Linking gives that app access as you.", and
shows the computer's name as text the app reported, not as a checked fact.
Only a signed-in person can approve; the recovery sign-in cannot. The browser
uses:

- `GET /device-links/{requestId}`: the computer as the app described it and
  where the request stands, never the code (a sign-in request of another person
  reads as `404`);
- `POST /device-links/{requestId}/approve` with `{ "code": "ABC-123" }` (case,
  spaces and the dash do not matter). The server derives the code again inside
  the approval's transaction and compares it in constant time. A wrong code is
  `422 validation_failed` with field `code`, code `wrong_code` and the message
  "That code does not match the one in your app." (never how close it was); it
  is counted, and the fifth wrong code cancels the request (`409 conflict`; the
  app's poll then says `denied`). Wrong codes are also limited per person
  (10 in 15 minutes, `429`). The same applies to signing in again;
- `POST /device-links/{requestId}/deny` (no code needed).

Both answer `409 conflict` when the request is no longer waiting or expired,
and `401` if the person was blocked or signed out a moment before.

## 3. Poll

```
POST /device-links/{requestId}/poll
{ "pollToken": "<pollToken>" }
```

Answers `status`:

- `waiting`: poll again after `pollSeconds`;
- `denied`: cancelled in the browser, by five wrong codes, the approving
  person was blocked, or (signing in again) the device was unlinked before the
  app collected it; the browser page then says the same;
- `expired`: too late, or already collected; start again;
- `linked`: `deviceToken` (given once), `deviceId` and `person` (`name`,
  `email`) are included.

Every answer carries `checkInSeconds` and `offlineLimitSeconds` (not
`offlineWarningSeconds`: the app uses 3 days until its first check-in, which
follows the link at once). A wrong poll
token reads like an unknown request (`404 not_found`). The first poll after
approval creates the device and hands out the token; the request is then used up
and a replay is told `expired`. Polling is limited per client address.

## The Device Token

256 random bits, sent as `Authorization: Bearer <deviceToken>` to the `/device/*`
routes. The server stores only its SHA-256 (unique), so a token identifies exactly
one device and that device one person. A missing, malformed or unknown token is
`401 unauthenticated`, the same for every cause. Unknown tokens are counted per
client address: after 20 in a minute the address is answered `429` without a
lookup. Keep it in the operating system's secret store, never in logs.

## 4. Check In

At start and every `checkInSeconds` (300):

```
POST /device/check-in
Authorization: Bearer <deviceToken>
{ "deviceName": "PERSON-DESK", "platform": "Windows 11", "appVersion": "0.9.0", "mailAccounts": 2 }
```

`mailAccounts` is how many mail accounts the app has (0 to 1000), never which.

The details are read best effort, after the verdict is decided: nothing in the
body can stop the app from being told `locked` or `unlinked`. A detail that is
missing, empty, of the wrong type or with control characters is ignored (the
stored value is kept), a text too long is shortened, a count out of range is
clamped, unknown fields are ignored, and a body that is not a JSON object is
ignored as a whole. The answer lists what was not stored as sent in
`adjustedDetails` (`field` and `adjustment`: `shortened`, `clamped` or
`ignored`; left out when there is nothing to say). The answer:

| Field | Meaning |
|---|---|
| `status` | `active` (keep working), `locked` (show the lock screen) or `unlinked` (go back to standalone use and forget the server and the token) |
| `reason` | `locked` only: `administrator`, `person_blocked` or `sign_in_required` |
| `administratorContact` | `locked` only: an administrator address for the lock screen |
| `deviceId`, `person` | Who the app is linked for (`person` is left out for `unlinked`) |
| `serverTime` | The server's clock, for the offline countdown |
| `checkInSeconds` | Check in again after this (300) |
| `offlineLimitSeconds` | Lock after this long without reaching the server (7 days) |
| `offlineWarningSeconds` | Start the countdown this long before the limit (3 days) |
| `adjustedDetails` | Details not stored as sent (see above); only when there are some |

What the app does with each answer of a check-in:

| Answer | The app |
|---|---|
| `200` | Did reach the server: does what `status` says and restarts the offline countdown from `serverTime` |
| `401 unauthenticated` | The server does not know this token any more (it was replaced by Sign In Again on another copy of the app, or the server's data was reset). Lock at once, as for `locked`, with "This server no longer knows this app": the way back is to link again (step 1), which makes a new device. Sign In Again cannot help: it needs a token the server knows |
| `429 rate_limited` | Wait `Retry-After` seconds and check in again; this did not reach the server for the offline countdown |
| `503 server_busy` | The server is there but busy for a moment (its database). Not "cannot reach", not a sign-in failure: keep the link, the token and the last state, show **Server Busy**, wait `Retry-After` (5) and check in again. Nothing was confirmed, so the offline countdown keeps counting |
| `413`, other `5xx`, or no answer | Did not reach the server: keep the last state, keep counting down, try again at the next check-in |

The server no longer answers `422` at check-in: a body it cannot use is
ignored (see above).

Lock, Unlink and Block are read on every request, so they apply at the next
check-in. The server stores the name, platform, version and account count only
from an `active` check-in: a locked, blocked or unlinking app cannot rename
itself. An unlinked app is told `unlinked` again whenever it asks, with nothing
about its person. Check-ins are limited per device.

## 5. Sign In Again

After a person is blocked and allowed again, their apps answer
`locked` / `sign_in_required` until the person signs in again in the app:

```
POST /device/sign-in-requests
Authorization: Bearer <deviceToken>
```

It answers like `POST /device-links` (step 1) and shares its per-address limit;
the app opens the page, shows the code for the person to type in the browser,
and polls the same way. Only that device's person can approve it, and
collecting it replaces the device token (the old one stops working). Refused
(`409 conflict`) for an unlinked app, one that unlinks at its next check-in,
and one that was not told `sign_in_required` or `person_blocked` (it does not
need to sign in again). If the device is unlinked before the app collects the
token, the poll says `denied` and nothing changes.

## The Desktop App's Side

What the app does, in `apps/desktop/src-tauri/src/server_link/` (user guide:
[Linking The Desktop App To A WeMailIt Server](desktop-server-link.md)):

- **Address.** Settings → WeMailIt Server takes a server address and shows it
  back exactly as it will be used: `https://host[:port]`, nothing else (no user
  name or password, no path, query or fragment, no other scheme). `http` is
  allowed only to `localhost`, `127.0.0.1` and `::1`, and only in debug builds
  (for tests and development). Connections use the engine's connect policy
  (`ConnectPolicy::desktop()`: every resolved address is vetted, then the app
  connects to a vetted one) and the engine's TLS settings with certificate
  checks always on (`wemailit_core::link_http`). Redirects are not followed and
  answers are capped at 64 KB.
- **Details sent.** `platform` is the Windows major version only (`Windows 11`,
  `Windows 10`, `Windows Server`), as the Devices table shows it, never a build
  number; `deviceName` is the computer's name, `appVersion` the app's.
  `mailAccounts` is a count.
- **Confirming the server.** Before `POST /device-links` is sent, the app itself
  (not the page) shows a native dialog, **Link To A WeMailIt Server**, naming the
  server's host, with the buttons **Link This App** and **Cancel**. Cancel sends
  nothing (`409 conflict`, "WeMailIt did not link this app. Nothing was sent to the
  server."). The page's warning and its tick stay as well. Only one such dialog is
  open at a time (`409` for another), and after a Cancel no new one opens for
  5 seconds (`429`). A host name longer than 253 characters is refused, so the
  name in the dialog is always readable. Starting, Sign In Again, Open The
  Browser Again and Check Now / Try Again are paced like other links the app
  opens (a few at once, then one every second; `429 rate_limited` otherwise).
- **Linking and Sign In Again.** The app opens `<server><linkPath>` (only when
  it is on the same server) in the system browser and shows the code; it polls
  every `pollSeconds` until `linked`, `denied` or `expired`, or until
  `expiresInSeconds` (at most 15 minutes, plus 30 seconds of grace) has passed on
  its monotonic clock. `link_wait` can be called more than once: a second caller
  joins the first and gets the same result, and a result that came while nobody
  waited is kept for the next call. Only the current request, while the app is
  still in the state it started from, can link. Sign In Again is offered on the
  `sign_in_required` lock screen only (a `person_blocked` person cannot sign in
  until unblocked).
- **The token** is kept in the operating system's secret store (Windows
  Credential Manager, as the mail passwords), with the server address. It is
  never written to a file or a log, and never handed to the web page; neither
  is the poll token. `server-link.json` in the data folder holds the rest
  (server, person, dates, last verdict, offline count), bounded when it is read
  as a server answer is (texts cut, check-in pause 1 minute to 1 hour, offline
  limit 1 hour to 90 days).
- **The file is sealed.** `server-link.json` carries an HMAC-SHA256 whose key is
  a second secret-store entry (`…/device-link-seal`), next to the token. The same
  entry holds the anchor of the lock state: while linked a guard (the server, the
  last verdict, the offline count, the limit), after an unlink the server that
  unlinked the app, and an epoch that goes up on every link and unlink (the file
  carries it too). At start:
  - the file is believed only when its check passes and its epoch is the seal
    entry's, so an older copy, even one the app sealed, is not;
  - while there is a guard it wins whatever the file says: the link is the
    guard's server, and the stricter of file and guard is kept (the harder lock,
    the guard's when both are as hard, the higher count, the lower limit);
  - an unlink counts only when the seal entry records it (it is written there
    before the file), and only then is a device token for that server removed as
    a leftover;
  - a file that is not believed, or a token whose file is missing, means linked
    and locked (`check_needed`, "Checking This App With Your WeMailIt Server")
    until a check-in succeeds.

  A seal entry that cannot be read is replaced, with a new key, after a check-in
  the server answers `active`; until then every start is `check_needed`. The file
  is written when something changes and once per minute of offline count, not
  each time the page asks for the state.
- **Check-ins** at start and every `checkInSeconds` (bounded to 1 minute to
  1 hour). `200` applies `status`; a `401 unauthenticated` from the server
  (a `401` whose body is not the server's error is not reached, as from a proxy)
  locks at once ("Your WeMailIt Server No Longer Knows This App") and allows
  linking again to the same server only; `429` waits `Retry-After` (1 second to
  1 hour) and counts as not reached; `503 server_busy` (the server's own code)
  sets `busy` instead of `unreachable` in `link_state`, changes nothing else
  (no unlink, the token kept, the lock or verdict as it was) and also waits
  `Retry-After` (5 seconds when it gives none); a `503` without that code (a
  proxy's page while the server is down) is not reached; anything else is not
  reached. An answer for a token that was replaced meanwhile (Sign In Again,
  linking again) is ignored.
- **A busy server.** Settings → WeMailIt Server shows the tag **Server Busy**
  (never **Cannot Reach The Server**) and "**The Server Is Busy.** The server is
  busy right now. Wait a moment and try again.", the same words as the web start
  screen; Try Again says the same line, and on a lock screen adds that the app
  stays locked until it can check in. Starting a link or Sign In Again when the
  server answers `503` rejects with `503 server_busy` (those words and the
  server's `Retry-After`), not `502 server_unreachable`; the warning stays so
  Link And Sign In can be pressed again.
- **Lock.** While locked, every mail, contacts, calendar, attachment and
  account command answers `403 forbidden` in the app itself (and the HTML mail
  frame and background sync stop; sync starts again on unlock); the page shows
  only the lock screen. Only the link commands answer. Nothing is deleted. When
  the lock changes the app tells the page at once (the DOM event
  `wemailit-link-changed`); the page also asks every 30 seconds. A mail window
  that was open stays mounted behind the lock screen, hidden and inert, so a
  message being written is not lost; nothing in it can be seen or reached, and
  neither can anything it put into the page body (sheets, dialogs, notes, the
  app's toast); reminders neither sound nor notify. What the page already holds
  stays in its memory until it unlocks. A send or another action already under
  way in the engine when the lock arrives still finishes (the lock refuses new
  commands; it does not cut one off halfway).
- **Offline count.** Counted while the app runs from a monotonic clock, or the
  wall clock when it moved further (a computer that slept); a wall clock set
  back adds nothing. The count is saved every minute; time while the app is
  closed is counted from the saved wall-clock checkpoint, forward only. The
  countdown starts `offlineWarningSeconds` before `offlineLimitSeconds` and is
  shown in the status bar ("Locks In 2 Days", with Try Again); at the limit the
  app locks itself until a check-in reaches the server.
- **Unlinked.** The app first records the unlink in the seal entry, then in the
  file, then deletes the token, forgets the server and goes back to standalone
  use, keeping its mail and mail accounts, and says so once in Settings →
  WeMailIt Server. A token left behind by a crash at that moment is deleted at
  the next start (the seal entry says so). If the seal entry could not record it,
  the next start is `check_needed` and the server is asked again. Saves of the
  file go through one writer, one at a time, each to its own temporary file.
  Before a new link to a server that unlinked the app stores its token, that
  unlink is cleared from the seal entry, so a crash then never removes the new
  token.
- **A token that is gone.** Only a saved administrator or blocked-person lock
  survives it: the app stays locked, says its link is lost, and offers no Link
  Again (the administrator must unlock it, or the app must be set up again).
  Otherwise a link without its token is treated like a `401`, with Link Again
  only to a server the seal entry, a believed file or the token entry vouched
  for; a link nothing vouches for stays `check_needed`. A secret store that
  cannot be read at start locks the app until a check-in answers.
- **Failing closed.** If the device token of a finished link or Sign In Again
  was stored but the app changed meanwhile (an unlink came in), the new token is
  removed again; for Sign In Again the server has already replaced the old
  token, so the app then asks to be linked again. Neither unlocks anything.

There is no unlink control in the app: only the server unlinks.
