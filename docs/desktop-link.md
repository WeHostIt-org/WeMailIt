# Linking The Desktop App To A Server

This is the contract between the WeMailIt desktop app and a WeMailIt server for
linked desktop apps (design/mockups/people-and-devices.html, decisions 13 to 19).
The server side is built (`crates/wemailit-server/src/api/devices.rs`,
`store/people.rs`); the desktop screens come later. The exact shapes are in
`api/openapi.json` under the `devices` tag.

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

Public, limited per client address (`429 rate_limited` with `Retry-After`). Each
text is required, at most 64 characters (32 for `appVersion`) and without control
characters (`422 validation_failed`).

`201` answers:

| Field | Meaning |
|---|---|
| `requestId` | The request id |
| `pollToken` | Secret, shown only here: send it back when polling. The server stores only its SHA-256 |
| `code` | Six characters as `XXX-XXX`. Show it large in the app: the person types it in the browser. The browser is never told it |
| `expiresAt` | Unix seconds; the request lasts 10 minutes |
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
- `denied`: cancelled in the browser, by five wrong codes, or the approving
  person was blocked;
- `expired`: too late, or already collected; start again;
- `linked`: `deviceToken` (given once), `deviceId` and `person` (`name`,
  `email`) are included.

Every answer carries `checkInSeconds` and `offlineLimitSeconds`. A wrong poll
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
The answer:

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

It answers like `POST /device-links` (step 1); the app opens the page, shows the
code for the person to type in the browser, and polls the same way. Only that device's person can approve it, and
collecting it replaces the device token (the old one stops working). An unlinked
app is refused (`409 conflict`).

## What Remains For The Desktop App

- The Link To A Server screen: ask, open the browser, show the code for the
  person to type in the browser ("Type this code in your browser"), poll, and
  keep the token in the operating system's secret store.
- The check-in timer, the offline countdown (from `offlineWarningSeconds`) and
  the self-lock at `offlineLimitSeconds`.
- The lock screen (with the reason and `administratorContact`), Sign In Again,
  and going back to standalone use on `unlinked`, keeping the mail and accounts.
- The read-only Linked Devices view in the app's settings.
