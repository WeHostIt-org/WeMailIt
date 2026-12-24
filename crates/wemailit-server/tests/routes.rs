//! Route classification: every API route has an access class, the public set is
//! exactly the reviewed allow-list, every route is documented, and every
//! non-public route refuses anonymous requests.

mod common;

use std::collections::BTreeSet;

use axum::http::{Method, StatusCode};
use common::TestServer;
use serde_json::json;
use wemailit_server::api::{routes, sso_routes, Access, ApiDoc};

/// The reviewed list of routes anyone may call. Adding a public route means adding
/// it here, in review.
const PUBLIC: &[(&str, &str)] = &[
    ("GET", "/health"),
    ("GET", "/openapi.json"),
    ("GET", "/setup/status"),
    ("POST", "/setup/session"),
    ("GET", "/auth/methods"),
    ("POST", "/auth/login"),
    ("POST", "/auth/recovery"),
    // The one-time mailbox password link (Administration · Mailcow · Reset
    // Password): the person who opens it has no WeMailIt session. Throttled per
    // address; the link itself is the only credential.
    ("POST", "/mailbox-password/check"),
    ("POST", "/mailbox-password/set"),
    // The one-time WeMailIt password link (Reset WeMailIt Password): the person
    // has no session; the sign-in limits per address apply, a link that does not
    // work counts as a failed sign-in, and the link is the only credential.
    ("POST", "/set-password/check"),
    ("POST", "/set-password/set"),
    // A desktop app asks to be linked and polls for the answer: limited per
    // address; nothing is linked until a signed-in person approves in the
    // browser, and the poll needs the secret poll token.
    ("POST", "/device-links"),
    ("POST", "/device-links/{requestId}/poll"),
    // Sign in with a passkey (passkeys D2): the challenge has its own limit
    // per address and a total cap; a refused answer counts as a failed
    // sign-in for the address. Nothing here tells whether an address has keys.
    ("POST", "/auth/passkey/begin"),
    ("POST", "/auth/passkey/finish"),
];

/// The reviewed Mailcow control routes: all for administrators. There is no
/// `DELETE`, and no route that deletes anything in Mailcow.
const MAILCOW_ADMIN: &[(&str, &str)] = &[
    ("GET", "/admin/mailcow"),
    ("POST", "/admin/mailcow/test"),
    ("PUT", "/admin/mailcow/connection"),
    ("PUT", "/admin/mailcow/changes-allowed"),
    ("POST", "/admin/mailcow/connection/remove"),
    ("GET", "/admin/mailcow/overview"),
    ("GET", "/admin/mailcow/mailboxes"),
    ("POST", "/admin/mailcow/mailboxes"),
    ("PUT", "/admin/mailcow/mailboxes/{address}"),
    ("POST", "/admin/mailcow/mailboxes/{address}/state"),
    ("PUT", "/admin/mailcow/mailboxes/{address}/protocols"),
    ("POST", "/admin/mailcow/mailboxes/{address}/password-link"),
    (
        "POST",
        "/admin/mailcow/mailboxes/{address}/password-link/withdraw",
    ),
    ("GET", "/admin/mailcow/mailboxes/{address}/app-passwords"),
    ("POST", "/admin/mailcow/mailboxes/{address}/app-passwords"),
    (
        "POST",
        "/admin/mailcow/mailboxes/{address}/app-passwords/{id}/state",
    ),
    ("POST", "/admin/mailcow/mailboxes/{address}/link-to-me"),
    ("POST", "/admin/mailcow/mailboxes/{address}/unlink-from-me"),
    ("GET", "/admin/mailcow/aliases"),
    ("POST", "/admin/mailcow/aliases"),
    ("PUT", "/admin/mailcow/aliases/{id}"),
    ("POST", "/admin/mailcow/aliases/{id}/state"),
    ("GET", "/admin/mailcow/domains"),
    ("GET", "/admin/mailcow/quarantine"),
    ("POST", "/admin/mailcow/quarantine/{id}/release"),
    ("GET", "/admin/mailcow/queue"),
    ("POST", "/admin/mailcow/queue/retry"),
    ("GET", "/admin/mailcow/logs/{kind}"),
    ("GET", "/admin/mailcow/changes"),
];

#[tokio::test]
async fn mailcow_routes_are_exactly_the_reviewed_list() {
    let s = TestServer::new();
    let (_, table) = routes(&s.state);
    let found: BTreeSet<(String, String, bool)> = table
        .iter()
        .filter(|r| r.path.starts_with("/admin/mailcow"))
        .map(|r| {
            (
                r.method.to_string(),
                r.path.to_owned(),
                r.access == Access::Administrator,
            )
        })
        .collect();
    let expected: BTreeSet<(String, String, bool)> = MAILCOW_ADMIN
        .iter()
        .map(|(m, p)| ((*m).to_owned(), (*p).to_owned(), true))
        .collect();
    assert_eq!(found, expected);
    assert!(!table
        .iter()
        .any(|r| r.path.contains("mailcow")
            && (r.method == Method::DELETE || r.path.contains("delete"))));
}

/// The reviewed single sign-on routes, below `/auth/oidc`. Both are public:
/// the browser arrives there before anyone is signed in. Each is throttled per
/// address and marked classified like every API route.
const SSO_PUBLIC: &[(&str, &str)] = &[("GET", "/{slug}/start"), ("GET", "/{slug}/callback")];

#[tokio::test]
async fn public_routes_are_exactly_the_allow_list() {
    let s = TestServer::new();
    let (_, table) = routes(&s.state);
    let public: BTreeSet<(String, String)> = table
        .iter()
        .filter(|r| r.access == Access::Public)
        .map(|r| (r.method.to_string(), r.path.to_owned()))
        .collect();
    let expected: BTreeSet<(String, String)> = PUBLIC
        .iter()
        .map(|(m, p)| ((*m).to_owned(), (*p).to_owned()))
        .collect();
    assert_eq!(public, expected);

    // The single sign-on table (below `/auth/oidc`, outside the API) is
    // public by design and holds exactly the reviewed start and callback.
    let (_, sso) = sso_routes(&s.state);
    let sso: BTreeSet<(String, String, bool)> = sso
        .iter()
        .map(|r| {
            (
                r.method.to_string(),
                r.path.to_owned(),
                r.access == Access::Public,
            )
        })
        .collect();
    let expected: BTreeSet<(String, String, bool)> = SSO_PUBLIC
        .iter()
        .map(|(m, p)| ((*m).to_owned(), (*p).to_owned(), true))
        .collect();
    assert_eq!(sso, expected);

    // Admin, setup and mail routes are classified by prefix as well, and the mail
    // class is used for mail routes only.
    for r in &table {
        if r.path.starts_with("/admin/") {
            assert_eq!(r.access, Access::Administrator, "{} {}", r.method, r.path);
        }
        if r.path.starts_with("/setup/") && r.access != Access::Public {
            assert_eq!(r.access, Access::SetupSession, "{} {}", r.method, r.path);
        }
        // The pending sign-in class is used for exactly the second-step routes.
        assert_eq!(
            r.path.starts_with("/auth/two-step"),
            r.access == Access::PendingSignIn,
            "{} {}",
            r.method,
            r.path
        );
        if r.path.starts_with("/account/") {
            assert_eq!(r.access, Access::SignedIn, "{} {}", r.method, r.path);
        }
        // The device class (a linked desktop app's token) is used for exactly
        // the `/device/` routes.
        assert_eq!(
            r.path.starts_with("/device/"),
            r.access == Access::Device,
            "{} {}",
            r.method,
            r.path
        );
        assert_eq!(
            r.path.starts_with("/mail/"),
            r.access == Access::Mail,
            "{} {}",
            r.method,
            r.path
        );
    }
}

/// The reviewed list of mail routes. Mail can be read, searched, synced, sent, flagged
/// and moved (to Archive, Trash, Junk or another folder), and drafts saved; nothing
/// deletes mail permanently except WeMailIt's own replaced or sent drafts (see the
/// drafts entries), and nothing changes accounts. Adding a route means adding it here, in
/// review, and `tests/mail.rs` covers every route in the table automatically.
const MAIL: &[(&str, &str)] = &[
    ("GET", "/mail/accounts"),
    ("GET", "/mail/accounts/{accountId}/folders"),
    ("POST", "/mail/accounts/{accountId}/sync"),
    ("POST", "/mail/accounts/{accountId}/send"),
    (
        "GET",
        "/mail/accounts/{accountId}/sent-copies/{idempotencyKey}",
    ),
    ("GET", "/mail/limits"),
    ("POST", "/mail/search"),
    // Mail search (search.html): Search On The Mail Server only searches the
    // person's own accounts and folders, words sent as IMAP literals or
    // quoted strings, rate limited; nothing is changed on the server. Saved
    // searches are the person's own; removing one keeps it for Undo, never
    // deleted.
    ("POST", "/mail/search/server"),
    // Opening a hit that is not downloaded: one message of the person's own
    // folder read (EXAMINE, BODY.PEEK) and stored as a sync stores it.
    ("POST", "/mail/search/server/open"),
    ("GET", "/mail/saved-searches"),
    ("POST", "/mail/saved-searches"),
    ("PUT", "/mail/saved-searches/{savedSearchId}"),
    ("POST", "/mail/saved-searches/{savedSearchId}/remove"),
    ("POST", "/mail/saved-searches/{savedSearchId}/restore"),
    ("GET", "/mail/folders/{folderId}/conversations"),
    ("POST", "/mail/folders/{folderId}/sync"),
    ("GET", "/mail/conversations/{conversationId}"),
    ("GET", "/mail/messages/{messageId}/body"),
    ("GET", "/mail/messages/{messageId}/html"),
    // Load Images: names a message, never an address (no open proxy); the
    // server fetches only that stored message's pictures, never in Junk.
    ("POST", "/mail/messages/{messageId}/images"),
    ("GET", "/mail/messages/{messageId}/html/with-images"),
    // Pictures in mail: the pictures sent inside a stored message (read-only,
    // raster pictures only by their bytes), one ZIP of them, and Always Load
    // From This Sender (the address comes from the verified message, never
    // from the request; never in Junk). Removing a sender deletes only that
    // WeMailIt setting, never mail.
    ("GET", "/mail/messages/{messageId}/pictures"),
    ("GET", "/mail/messages/{messageId}/pictures/{index}"),
    ("GET", "/mail/messages/{messageId}/picture-archive"),
    ("POST", "/mail/messages/{messageId}/trusted-sender"),
    ("GET", "/mail/trusted-senders"),
    ("DELETE", "/mail/trusted-senders/{senderId}"),
    ("GET", "/mail/messages/{messageId}/attachments/{index}"),
    // Save All: the listed attachments of a stored message in one stored ZIP
    // (read-only; safe unique names; never more than one attachment's limit).
    ("GET", "/mail/messages/{messageId}/attachment-archive"),
    ("POST", "/mail/folders/{folderId}/flags"),
    ("POST", "/mail/folders/{folderId}/move"),
    // Signatures and templates: each person's own (removing keeps them 30
    // days under Recently Removed, then only they are forgotten); HTML
    // cleaned and pictures checked on the server; template files only ever
    // answered as base64 in JSON.
    ("GET", "/mail/signatures"),
    ("POST", "/mail/signatures"),
    ("GET", "/mail/signatures/{signatureId}"),
    ("PUT", "/mail/signatures/{signatureId}"),
    ("POST", "/mail/signatures/{signatureId}/remove"),
    ("POST", "/mail/signatures/{signatureId}/restore"),
    ("PUT", "/mail/signature-defaults"),
    ("PUT", "/mail/signature-settings"),
    ("GET", "/mail/templates"),
    ("POST", "/mail/templates"),
    ("GET", "/mail/templates/{templateId}"),
    ("PUT", "/mail/templates/{templateId}"),
    ("GET", "/mail/templates/{templateId}/files/{fileId}"),
    ("POST", "/mail/templates/{templateId}/remove"),
    ("POST", "/mail/templates/{templateId}/restore"),
    // Send Later and Snooze (send-later-snooze.html).
    ("GET", "/mail/scheduled"),
    ("POST", "/mail/accounts/{accountId}/scheduled"),
    ("POST", "/mail/scheduled/{scheduledId}/pause"),
    ("PUT", "/mail/scheduled/{scheduledId}/time"),
    ("POST", "/mail/scheduled/{scheduledId}/send-now"),
    ("POST", "/mail/scheduled/{scheduledId}/keep-as-draft"),
    ("POST", "/mail/scheduled/resume-held"),
    ("GET", "/mail/snoozed"),
    ("POST", "/mail/folders/{folderId}/snooze"),
    ("PUT", "/mail/snoozed/{snoozeId}/time"),
    ("POST", "/mail/snoozed/{snoozeId}/wake"),
    ("GET", "/mail/accounts/{accountId}/snoozed-folder"),
    ("PUT", "/mail/accounts/{accountId}/snoozed-folder"),
    // Tags on mail: each person's own list (removing keeps it 30 days under
    // Recently Removed, nothing is deleted); tagging names a tag id, never a
    // keyword, and only removes or adds that keyword on the server.
    ("GET", "/mail/tags"),
    ("POST", "/mail/tags"),
    ("POST", "/mail/tags/adopt"),
    ("POST", "/mail/tags/common"),
    ("PUT", "/mail/tags/{tagId}"),
    ("GET", "/mail/tags/{tagId}/conversations"),
    ("GET", "/mail/tags/{tagId}/places"),
    ("POST", "/mail/tags/{tagId}/remove"),
    ("POST", "/mail/tags/{tagId}/restore"),
    ("GET", "/mail/folders/{folderId}/tag-rules"),
    ("POST", "/mail/folders/{folderId}/tags"),
    ("GET", "/mail/sync-status"),
    ("GET", "/mail/accounts/{accountId}/filters"),
    ("PUT", "/mail/accounts/{accountId}/filters"),
    ("POST", "/mail/accounts/{accountId}/filters/apply"),
    // Vacation Reply: kept in the same filter script; switching it off keeps
    // the text, nothing is deleted.
    ("GET", "/mail/accounts/{accountId}/vacation"),
    ("PUT", "/mail/accounts/{accountId}/vacation"),
    ("GET", "/mail/sync-settings"),
    ("PUT", "/mail/sync-settings"),
    // Contacts (read-only address books, completion, the sender check):
    // nothing writes to an address book; forgetting changes only Recently
    // Written To, kept by WeMailIt.
    ("GET", "/mail/address-books"),
    ("POST", "/mail/accounts/{accountId}/contacts/sync"),
    ("GET", "/mail/accounts/{accountId}/contacts/sync"),
    ("POST", "/mail/contacts/query"),
    ("GET", "/mail/contacts/{contactId}"),
    ("POST", "/mail/contacts/complete"),
    // Contacts, round three: lists shown and used as recipients (read-only):
    // contacts and lists turned into addresses, changing nothing.
    ("POST", "/mail/contacts/recipients"),
    ("POST", "/mail/contacts/senders"),
    ("POST", "/mail/contacts/recent/forget"),
    // Contacts, round two: the first routes that write to an address book on
    // the mail server, only a writable one, never over a newer version.
    // Deleting keeps a copy under Recently Deleted (restorable for 30 days);
    // export only reads what is stored here.
    ("POST", "/mail/address-books/{bookId}/contacts"),
    ("PUT", "/mail/contacts/{contactId}"),
    ("POST", "/mail/contacts/{contactId}/copy"),
    ("POST", "/mail/contacts/delete"),
    ("GET", "/mail/contacts/deleted"),
    ("POST", "/mail/contacts/deleted/restore"),
    ("POST", "/mail/contacts/export"),
    // Contact lists changed (B1-B7): made, changed by a diff, undone for two minutes,
    // copied into a writable book; the lists a person is in. Deleting a list goes
    // through the contacts' delete (and Recently Deleted).
    ("POST", "/mail/address-books/{bookId}/lists"),
    ("PUT", "/mail/lists/{listId}"),
    ("POST", "/mail/list-changes/{changeId}/undo"),
    ("POST", "/mail/lists/{listId}/copy"),
    ("GET", "/mail/contacts/{contactId}/lists"),
    // Duplicate contacts and merging: found from the stored cards; a merge
    // keeps copies under Recently Deleted first and can be undone.
    ("GET", "/mail/accounts/{accountId}/contact-duplicates"),
    ("POST", "/mail/contact-duplicates/hidden"),
    ("POST", "/mail/contact-merges/preview"),
    ("POST", "/mail/contact-merges"),
    ("POST", "/mail/contact-merges/{mergeId}/finish"),
    ("POST", "/mail/contact-merges/{mergeId}/undo"),
    // Calendars, round one (read-only calendars from the range index): the
    // only write is show/hide, kept by WeMailIt and never sent to the server.
    ("GET", "/mail/calendars"),
    ("POST", "/mail/accounts/{accountId}/calendars/sync"),
    ("GET", "/mail/accounts/{accountId}/calendars/sync"),
    ("POST", "/mail/calendars/{calendarId}/shown"),
    ("GET", "/mail/calendars/events"),
    ("GET", "/mail/calendars/events/{eventId}"),
    // Calendars, round two: the first routes that write to a calendar on the
    // mail server, only a writable one, never over a newer version, never a
    // meeting. Deleting a whole event keeps a copy under Recently Deleted
    // first (restorable for 30 days). Settings and reminder states are kept
    // by WeMailIt; reading reminders is passive and changes nothing.
    ("GET", "/mail/calendars/events/{eventId}/editor"),
    ("POST", "/mail/calendars/{calendarId}/events"),
    ("PUT", "/mail/calendars/events/{eventId}"),
    ("POST", "/mail/calendars/events/{eventId}/delete"),
    ("POST", "/mail/calendars/events/{eventId}/transfer"),
    ("POST", "/mail/calendars/events/{eventId}/split"),
    ("GET", "/mail/calendars/transfers"),
    ("POST", "/mail/calendars/transfers/{transferId}"),
    ("GET", "/mail/calendars/deleted"),
    ("POST", "/mail/calendars/deleted/restore"),
    ("GET", "/mail/calendar-settings"),
    ("PUT", "/mail/calendar-settings"),
    ("GET", "/mail/calendars/reminders"),
    ("POST", "/mail/calendars/reminders/state"),
    // Calendars subscribed by address and calendar files imported
    // (calendar-next.html, view 5): an address is read by this server only,
    // https on port 443 to a public address (also after every redirect and
    // once looked up), at most 5 MB, 20 seconds and 3 redirects; kept in
    // WeMailIt, never on the mail server. A file is previewed, then its
    // events are added as the person's own without people, never over one
    // that is there. Removing a subscription keeps it for 30 days.
    ("POST", "/mail/accounts/{accountId}/calendars/subscriptions"),
    ("POST", "/mail/calendars/{calendarId}/subscription/refresh"),
    ("PUT", "/mail/calendars/{calendarId}/subscription"),
    ("DELETE", "/mail/calendars/{calendarId}/subscription"),
    ("POST", "/mail/calendars/{calendarId}/subscription/restore"),
    ("GET", "/mail/calendars/subscriptions/removed"),
    ("POST", "/mail/calendars/{calendarId}/import"),
    ("POST", "/mail/calendars/imports/{token}/preview"),
    ("POST", "/mail/calendars/imports/{token}/events"),
    ("DELETE", "/mail/calendars/imports/{token}"),
    // Export As Calendar File: a download made from the stored copy, never of
    // a subscribed calendar.
    ("POST", "/mail/calendars/{calendarId}/export"),
    // Calendars, round three: meetings. Reading an invitation in a mail never
    // changes, adds or sends anything; every answer, update and removal is
    // the person's own request, only to the organizer, through the normal
    // send path and its limits, only for the same event in their own
    // calendar.
    ("POST", "/mail/calendars/events/{eventId}/answer"),
    ("GET", "/mail/messages/{messageId}/invitation"),
    ("POST", "/mail/messages/{messageId}/invitation/answer"),
    ("POST", "/mail/messages/{messageId}/invitation/update"),
    ("POST", "/mail/messages/{messageId}/invitation/remove"),
    // Add To My Calendar Only (Meetings D3): an invitation not addressed to
    // the person, added as their own event without people; nothing is sent.
    ("POST", "/mail/messages/{messageId}/invitation/add"),
    // Searching events (calendar-next.html, view 3): only reads the person's
    // own stored copy of the calendars they show; a POST so the words are
    // never in an address or a log line. Nothing is fetched or changed.
    ("POST", "/mail/calendars/search"),
    // The Scheduling Assistant's busy times: asked of the calendar account's
    // own mail server, about the account and the people on that server only;
    // busy, tentative and away times only, never what anyone's events are. A
    // POST so the addresses are never in an address. Nothing is stored.
    ("POST", "/mail/calendars/{calendarId}/free-busy"),
    // Drafts saved on the server, round one. Saving stores the new copy
    // first; the only permanent removals in WeMailIt are here and after a
    // send: the replaced copy, only when it is verified to be WeMailIt's own
    // copy of this draft (by UID, UIDVALIDITY, draft id and its own
    // Message-ID, with UID EXPUNGE of that one UID, never a plain EXPUNGE),
    // and the draft once its message was sent and saved in Sent. A draft of
    // another program goes to Trash. A Drafts folder is made only when the
    // person asks.
    ("GET", "/mail/accounts/{accountId}/drafts-folder"),
    ("POST", "/mail/accounts/{accountId}/drafts-folder"),
    ("POST", "/mail/accounts/{accountId}/drafts"),
    ("GET", "/mail/messages/{messageId}/draft"),
    // Drafts, round two. Keeping one copy of a draft changed elsewhere moves
    // the other to Trash (UID MOVE, or UID COPY + UID EXPUNGE of exactly
    // those UIDs; refused without MOVE and UIDPLUS), never removing it for
    // good, fenced right before the move. Save To Sent appends the message
    // as it was sent to Sent, then removes the draft as after a send (the
    // same second permanent removal, not a new one).
    ("POST", "/mail/messages/{messageId}/draft/choose"),
    ("POST", "/mail/messages/{messageId}/draft/save-to-sent"),
];

/// The reviewed list of routes a pending sign-in (password accepted, second
/// step not done) may call. Adding one means adding it here, in review;
/// `tests/two_step.rs` checks that a pending sign-in opens nothing else.
const PENDING_SIGN_IN: &[(&str, &str)] = &[
    ("GET", "/auth/two-step"),
    ("POST", "/auth/two-step/code"),
    ("POST", "/auth/two-step/recovery-code"),
    ("POST", "/auth/two-step/setup"),
    ("POST", "/auth/two-step/setup/confirm"),
    ("POST", "/auth/two-step/recovery-codes"),
    ("POST", "/auth/two-step/finish"),
    ("POST", "/auth/two-step/cancel"),
    // A security key as the second step, and the one key added at the
    // set-up stage (passkeys D8, D30).
    ("POST", "/auth/two-step/security-key/begin"),
    ("POST", "/auth/two-step/security-key/finish"),
    ("POST", "/auth/two-step/setup/security-key/begin"),
    ("POST", "/auth/two-step/setup/security-key/finish"),
];

/// The reviewed passkey routes and their classes (passkeys D25: none is
/// reachable with a linked desktop app's token).
const PASSKEYS: &[(&str, &str, Access)] = &[
    ("POST", "/auth/passkey/begin", Access::Public),
    ("POST", "/auth/passkey/finish", Access::Public),
    (
        "POST",
        "/auth/two-step/security-key/begin",
        Access::PendingSignIn,
    ),
    (
        "POST",
        "/auth/two-step/security-key/finish",
        Access::PendingSignIn,
    ),
    (
        "POST",
        "/auth/two-step/setup/security-key/begin",
        Access::PendingSignIn,
    ),
    (
        "POST",
        "/auth/two-step/setup/security-key/finish",
        Access::PendingSignIn,
    ),
    ("GET", "/account/passkeys", Access::SignedIn),
    ("POST", "/account/passkeys/register/begin", Access::SignedIn),
    (
        "POST",
        "/account/passkeys/register/finish",
        Access::SignedIn,
    ),
    (
        "POST",
        "/account/passkeys/password-change-review",
        Access::SignedIn,
    ),
    ("PUT", "/account/passkeys/{keyId}", Access::SignedIn),
    ("POST", "/account/passkeys/{keyId}/remove", Access::SignedIn),
    ("POST", "/account/confirm/passkey/begin", Access::SignedIn),
    ("POST", "/account/confirm/passkey/finish", Access::SignedIn),
    ("GET", "/admin/passkeys", Access::Administrator),
    ("PUT", "/admin/passkeys", Access::Administrator),
    (
        "GET",
        "/admin/people/{userId}/passkeys",
        Access::Administrator,
    ),
    (
        "POST",
        "/admin/people/{userId}/passkeys/{keyId}/remove",
        Access::Administrator,
    ),
];

#[tokio::test]
async fn passkey_routes_are_exactly_the_reviewed_list() {
    let s = TestServer::new();
    let (_, table) = routes(&s.state);
    let found: BTreeSet<(String, String, String)> = table
        .iter()
        .filter(|r| r.path.contains("passkey") || r.path.contains("security-key"))
        .map(|r| {
            (
                r.method.to_string(),
                r.path.to_owned(),
                format!("{:?}", r.access),
            )
        })
        .collect();
    let expected: BTreeSet<(String, String, String)> = PASSKEYS
        .iter()
        .map(|(m, p, a)| ((*m).to_owned(), (*p).to_owned(), format!("{a:?}")))
        .collect();
    assert_eq!(found, expected);
    assert!(PASSKEYS.iter().all(|(_, _, a)| *a != Access::Device));
}

/// The reviewed Single Sign-On page routes: administrators only. Allowing a
/// re-link needs a fresh "Confirm It Is You" (`tests/sso.rs`).
const SINGLE_SIGN_ON_ADMIN: &[(&str, &str)] = &[
    ("GET", "/admin/single-sign-on"),
    (
        "POST",
        "/admin/single-sign-on/providers/{providerId}/people/{userId}/allow-relink",
    ),
    (
        "POST",
        "/admin/single-sign-on/providers/{providerId}/people/{userId}/cancel-relink",
    ),
    (
        "POST",
        "/admin/single-sign-on/providers/{providerId}/allow-relink-all",
    ),
    ("PUT", "/admin/single-sign-on/providers/{providerId}"),
    ("POST", "/admin/single-sign-on/providers/{providerId}/check"),
    ("POST", "/admin/single-sign-on/providers/{providerId}/test"),
    (
        "POST",
        "/admin/single-sign-on/providers/{providerId}/remove",
    ),
    (
        "POST",
        "/admin/single-sign-on/providers/{providerId}/people/{userId}/mailbox/connect",
    ),
    (
        "POST",
        "/admin/single-sign-on/providers/{providerId}/people/{userId}/mailbox/disconnect",
    ),
    (
        "POST",
        "/admin/single-sign-on/providers/{providerId}/people/{userId}/remove-link",
    ),
    (
        "POST",
        "/admin/single-sign-on/providers/{providerId}/invitations",
    ),
    (
        "POST",
        "/admin/single-sign-on/providers/{providerId}/invitations/{invitationId}/cancel",
    ),
];

#[tokio::test]
async fn single_sign_on_admin_routes_are_exactly_the_reviewed_list() {
    let s = TestServer::new();
    let (_, table) = routes(&s.state);
    let found: BTreeSet<(String, String, bool)> = table
        .iter()
        .filter(|r| r.path.starts_with("/admin/single-sign-on"))
        .map(|r| {
            (
                r.method.to_string(),
                r.path.to_owned(),
                r.access == Access::Administrator,
            )
        })
        .collect();
    let expected: BTreeSet<(String, String, bool)> = SINGLE_SIGN_ON_ADMIN
        .iter()
        .map(|(m, p)| ((*m).to_owned(), (*p).to_owned(), true))
        .collect();
    assert_eq!(found, expected);
}

#[tokio::test]
async fn pending_sign_in_routes_are_exactly_the_reviewed_list() {
    let s = TestServer::new();
    let (_, table) = routes(&s.state);
    let pending: BTreeSet<(String, String)> = table
        .iter()
        .filter(|r| r.access == Access::PendingSignIn)
        .map(|r| (r.method.to_string(), r.path.to_owned()))
        .collect();
    let expected: BTreeSet<(String, String)> = PENDING_SIGN_IN
        .iter()
        .map(|(m, p)| ((*m).to_owned(), (*p).to_owned()))
        .collect();
    assert_eq!(pending, expected);
}

#[tokio::test]
async fn mail_routes_are_exactly_the_reviewed_list() {
    let s = TestServer::new();
    let (_, table) = routes(&s.state);
    let mail: BTreeSet<(String, String)> = table
        .iter()
        .filter(|r| r.access == Access::Mail)
        .map(|r| (r.method.to_string(), r.path.to_owned()))
        .collect();
    let expected: BTreeSet<(String, String)> = MAIL
        .iter()
        .map(|(m, p)| ((*m).to_owned(), (*p).to_owned()))
        .collect();
    assert_eq!(mail, expected);
}

/// Passive routes do not refresh the session's idle time or count as the
/// person being active; only the mail window's status poll and the
/// calendar's reminder poll are.
#[tokio::test]
async fn passive_routes_are_exactly_the_reviewed_list() {
    let s = TestServer::new();
    let (_, table) = routes(&s.state);
    let passive: Vec<(String, String, Access)> = table
        .iter()
        .filter(|r| r.passive)
        .map(|r| (r.method.to_string(), r.path.to_owned(), r.access))
        .collect();
    assert_eq!(
        passive,
        [
            (
                "GET".to_owned(),
                "/mail/sync-status".to_owned(),
                Access::Mail
            ),
            (
                "GET".to_owned(),
                "/mail/calendars/reminders".to_owned(),
                Access::Mail
            )
        ]
    );

    // Passive when asked (`X-Passive-Request: 1` on a GET, or on the one POST
    // lookup): exactly the mail reads the mail window makes again by itself
    // after a sync by itself, the Contacts window's reads while a contacts
    // sync runs (Recently Deleted's count and a person's lists included; none of
    // the routes that change contacts or lists), the sender check of a list loaded again, and the
    // Calendar window's reads while a calendar sync runs or after one by
    // itself (an event search run again by the panel included), and its
    // round-two reads that change nothing (the editor's
    // starting values, Recently Deleted, Settings → Calendar; none of the
    // routes that change events, settings or a reminder).
    let when_asked: Vec<(String, String, Access)> = table
        .iter()
        .filter(|r| r.passive_when_asked)
        .map(|r| (r.method.to_string(), r.path.to_owned(), r.access))
        .collect();
    let expected: Vec<(String, String, Access)> = [
        ("GET", "/mail/accounts"),
        ("GET", "/mail/accounts/{accountId}/folders"),
        ("GET", "/mail/folders/{folderId}/conversations"),
        ("GET", "/mail/conversations/{conversationId}"),
        ("GET", "/mail/address-books"),
        ("GET", "/mail/accounts/{accountId}/contacts/sync"),
        ("GET", "/mail/contacts/{contactId}"),
        ("POST", "/mail/contacts/senders"),
        ("GET", "/mail/contacts/deleted"),
        ("GET", "/mail/contacts/{contactId}/lists"),
        ("GET", "/mail/accounts/{accountId}/contact-duplicates"),
        ("GET", "/mail/calendars"),
        ("GET", "/mail/accounts/{accountId}/calendars/sync"),
        ("GET", "/mail/calendars/events"),
        ("GET", "/mail/calendars/events/{eventId}"),
        ("POST", "/mail/calendars/search"),
        ("GET", "/mail/calendars/events/{eventId}/editor"),
        ("GET", "/mail/calendars/transfers"),
        ("GET", "/mail/calendars/deleted"),
        ("GET", "/mail/calendar-settings"),
        ("GET", "/mail/calendars/subscriptions/removed"),
    ]
    .iter()
    .map(|(m, p)| ((*m).to_owned(), (*p).to_owned(), Access::Mail))
    .collect();
    assert_eq!(when_asked, expected);
    // No route is both, and none of the SSO routes is either.
    assert!(!table.iter().any(|r| r.passive && r.passive_when_asked));
    let (_, sso) = sso_routes(&s.state);
    assert!(!sso.iter().any(|r| r.passive || r.passive_when_asked));
}

/// Recovery sessions cannot open mail: 403 on every mail route, before any id is
/// looked at.
#[tokio::test]
async fn recovery_sessions_get_403_on_every_mail_route() {
    let s = TestServer::new();
    s.set_up().await;
    let mut a = s.client();
    let r = a
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": common::ADMIN_EMAIL, "password": common::ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    a.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    let (_, table) = routes(&s.state);
    for r in table.iter().filter(|r| r.access == Access::Mail) {
        let res = a
            .send(r.method.clone(), &common::concrete(r.path, "1"), None, &[])
            .await;
        assert_eq!(
            (res.status, res.code().as_str()),
            (StatusCode::FORBIDDEN, "forbidden"),
            "{} {} answered {}",
            r.method,
            r.path,
            res.body
        );
    }
}

/// The passkey routes that change your own keys or the switches refuse the
/// recovery sign-in (passkeysweb-sec L1) before any id is looked at. Reading
/// and removing another person's keys moved out (owner's decision,
/// 2026-12-05: "admins can recover everything").
const PASSKEY_ROUTES_REFUSED_TO_RECOVERY: &[(&str, &str, &str)] = &[
    ("PUT", "/account/passkeys/{keyId}", r#"{"name":"x"}"#),
    ("POST", "/account/passkeys/{keyId}/remove", "{}"),
    ("PUT", "/admin/passkeys", r#"{"signIn":true}"#),
    (
        "POST",
        "/account/passkeys/register/begin",
        r#"{"name":"x"}"#,
    ),
    (
        "POST",
        "/account/passkeys/password-change-review",
        r#"{"removeAll":true}"#,
    ),
    (
        "POST",
        "/account/two-step/disable",
        r#"{"alsoRemovePasskeys":true}"#,
    ),
];

/// Administrator actions that recover another person's account and are allowed
/// from the recovery sign-in (owner's decision, 2026-12-05: "An admin should
/// always be able to recover a user account"; and "admins can recover
/// everything"). They still need a fresh proof (from the recovery sign-in
/// always, Unblock and Reset Password included), so without one they answer
/// `confirm_required`, not `forbidden`. None works on the administrator's own
/// account from the recovery sign-in.
const RECOVER_ANOTHER_PERSON_ROUTES: &[(&str, &str, &str)] = &[
    ("POST", "/admin/two-step/people/{userId}/reset", "{}"),
    (
        "POST",
        "/admin/people/{userId}/passkeys/{keyId}/remove",
        r#"{"reason":"x"}"#,
    ),
    ("POST", "/admin/people/{userId}/unblock", "{}"),
    (
        "POST",
        "/admin/mailcow/mailboxes/{address}/password-link",
        r#"{"blockSignIn":true}"#,
    ),
    // Security review L2: a link made by mistake can be withdrawn at once.
    (
        "POST",
        "/admin/mailcow/mailboxes/{address}/password-link/withdraw",
        "{}",
    ),
    // Never for an administrator from the recovery sign-in (H1).
    (
        "POST",
        "/admin/single-sign-on/providers/{providerId}/people/{userId}/allow-relink",
        "{}",
    ),
    // Reset WeMailIt Password (admin-password-reset D1); never for an
    // administrator from the recovery sign-in (security review H1, M1).
    ("POST", "/admin/people/{userId}/password-link", "{}"),
    (
        "POST",
        "/admin/people/{userId}/password-link/withdraw",
        "{}",
    ),
];

#[tokio::test]
async fn recovery_sessions_get_403_on_passkey_changes() {
    let s = TestServer::new();
    s.set_up().await;
    let mut a = s.client();
    let r = a
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": common::ADMIN_EMAIL, "password": common::ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    a.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    let (_, table) = routes(&s.state);
    for (m, p, body) in PASSKEY_ROUTES_REFUSED_TO_RECOVERY {
        assert!(
            table
                .iter()
                .any(|r| r.method.as_str() == *m && r.path == *p),
            "{m} {p} is a route"
        );
        let method = Method::from_bytes(m.as_bytes()).unwrap();
        let body: Option<serde_json::Value> =
            (!body.is_empty()).then(|| serde_json::from_str(body).unwrap());
        let res = a
            .send(method, &common::concrete(p, "1"), body.as_ref(), &[])
            .await;
        assert_eq!(
            (res.status, res.code().as_str()),
            (StatusCode::FORBIDDEN, "forbidden"),
            "{m} {p} answered {}",
            res.body
        );
    }
    for (m, p, body) in RECOVER_ANOTHER_PERSON_ROUTES {
        let route = table
            .iter()
            .find(|r| r.method.as_str() == *m && r.path == *p)
            .unwrap_or_else(|| panic!("{m} {p} is a route"));
        assert_eq!(route.access, Access::Administrator, "{m} {p}");
        assert!(
            !PASSKEY_ROUTES_REFUSED_TO_RECOVERY
                .iter()
                .any(|(rm, rp, _)| rm == m && rp == p),
            "{m} {p} is in one list only"
        );
        let method = Method::from_bytes(m.as_bytes()).unwrap();
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        let res = a
            .send(method, &common::concrete(p, "1"), Some(&body), &[])
            .await;
        assert_eq!(
            (res.status, res.code().as_str()),
            (StatusCode::FORBIDDEN, "confirm_required"),
            "{m} {p} answered {}",
            res.body
        );
    }
}

/// Administrator routes, other than the passkey ones above, that refuse the
/// recovery sign-in as a whole (`refuse_recovery` / `refuse_from_recovery` /
/// Mailcow `require_change`): changing people and devices, Mailcow control,
/// the mail server, and who may sign in or re-link with single sign-on (all at
/// once; and, since security review H1, every change of a provider and Remove
/// Link). The recover-another-person routes above are the only exceptions.
const ADMIN_ROUTES_REFUSED_TO_RECOVERY: &[(&str, &str)] = &[
    ("POST", "/admin/shared-mailboxes"),
    ("POST", "/admin/shared-mailboxes/{address}/people"),
    ("POST", "/admin/shared-mailboxes/{address}/stop"),
    ("PUT", "/admin/settings/mail-server"),
    ("DELETE", "/admin/settings/mail-server"),
    (
        "POST",
        "/admin/single-sign-on/providers/{providerId}/allow-relink-all",
    ),
    (
        "POST",
        "/admin/single-sign-on/providers/{providerId}/invitations",
    ),
    ("PUT", "/admin/single-sign-on/providers/{providerId}"),
    ("POST", "/admin/single-sign-on/providers/{providerId}/test"),
    (
        "POST",
        "/admin/single-sign-on/providers/{providerId}/remove",
    ),
    (
        "POST",
        "/admin/single-sign-on/providers/{providerId}/people/{userId}/mailbox/connect",
    ),
    (
        "POST",
        "/admin/single-sign-on/providers/{providerId}/people/{userId}/mailbox/disconnect",
    ),
    (
        "POST",
        "/admin/single-sign-on/providers/{providerId}/people/{userId}/remove-link",
    ),
    ("POST", "/admin/mailcow/test"),
    ("PUT", "/admin/mailcow/connection"),
    ("PUT", "/admin/mailcow/changes-allowed"),
    ("POST", "/admin/mailcow/connection/remove"),
    ("POST", "/admin/mailcow/mailboxes"),
    ("PUT", "/admin/mailcow/mailboxes/{address}"),
    ("POST", "/admin/mailcow/mailboxes/{address}/state"),
    ("PUT", "/admin/mailcow/mailboxes/{address}/protocols"),
    ("POST", "/admin/mailcow/mailboxes/{address}/link-to-me"),
    ("POST", "/admin/mailcow/mailboxes/{address}/unlink-from-me"),
    ("POST", "/admin/mailcow/mailboxes/{address}/app-passwords"),
    (
        "POST",
        "/admin/mailcow/mailboxes/{address}/app-passwords/{id}/state",
    ),
    ("POST", "/admin/mailcow/aliases"),
    ("PUT", "/admin/mailcow/aliases/{id}"),
    ("POST", "/admin/mailcow/aliases/{id}/state"),
    ("POST", "/admin/mailcow/quarantine/{id}/release"),
    ("POST", "/admin/mailcow/queue/retry"),
    ("POST", "/admin/people"),
    ("POST", "/admin/people/{userId}/block"),
    ("POST", "/admin/people/{userId}/mailcow/block"),
    ("POST", "/admin/people/{userId}/mailcow/allow"),
    ("GET", "/admin/devices"),
    ("POST", "/admin/devices/{deviceId}/lock"),
    ("POST", "/admin/devices/{deviceId}/unlock"),
    ("POST", "/admin/devices/{deviceId}/unlink"),
];

/// Administrator routes a recovery session may use, each reviewed: reads, the
/// settings the recovery sign-in exists to repair (Local Accounts; Mailbox
/// Login only off and single sign-on not at all, both checked inside
/// `put_sign_in`), the two-step policy, cancelling a permission to re-link or
/// an invitation, and checking a provider change without saving it. The People
/// reads (the list, a person's panel and a person's keys) were added with
/// "admins can recover everything" (2026-12-05): Unblock and Remove For A
/// Person need them to find the person and the key.
const ADMIN_ROUTES_ALLOWED_FOR_RECOVERY: &[(&str, &str)] = &[
    ("GET", "/admin/shared-mailboxes"),
    ("GET", "/admin/people"),
    ("GET", "/admin/people/{userId}"),
    ("GET", "/admin/people/{userId}/passkeys"),
    ("GET", "/admin/settings/general"),
    ("PUT", "/admin/settings/general"),
    ("GET", "/admin/settings/sign-in"),
    // Partly refused inside: Mailbox Login changes except turning it off, and
    // every change of single sign-on.
    ("PUT", "/admin/settings/sign-in"),
    ("GET", "/admin/settings/mail-server"),
    ("GET", "/admin/two-step"),
    ("PUT", "/admin/two-step"),
    ("GET", "/admin/passkeys"),
    ("GET", "/admin/audit-log"),
    ("GET", "/admin/single-sign-on"),
    (
        "POST",
        "/admin/single-sign-on/providers/{providerId}/people/{userId}/cancel-relink",
    ),
    ("POST", "/admin/single-sign-on/providers/{providerId}/check"),
    (
        "POST",
        "/admin/single-sign-on/providers/{providerId}/invitations/{invitationId}/cancel",
    ),
    ("GET", "/admin/mailcow"),
    ("GET", "/admin/mailcow/overview"),
    ("GET", "/admin/mailcow/mailboxes"),
    ("GET", "/admin/mailcow/aliases"),
    ("GET", "/admin/mailcow/domains"),
    ("GET", "/admin/mailcow/mailboxes/{address}/app-passwords"),
    ("GET", "/admin/mailcow/quarantine"),
    ("GET", "/admin/mailcow/queue"),
    ("GET", "/admin/mailcow/logs/{kind}"),
    ("GET", "/admin/mailcow/changes"),
    // Reset WeMailIt Password: the state (from the recovery sign-in without the
    // names of linked desktop apps).
    ("GET", "/admin/people/{userId}/password-link"),
];

/// adminrecover-sec L2 (c): every administrator route has been reviewed for the
/// recovery sign-in. Each is in exactly one list: refused (the passkey list or
/// `ADMIN_ROUTES_REFUSED_TO_RECOVERY`), `RECOVER_ANOTHER_PERSON_ROUTES`, or
/// `ADMIN_ROUTES_ALLOWED_FOR_RECOVERY`. A new administrator route fails here
/// until someone puts it in one of them. The refused GET routes are also sent
/// from a recovery session and must answer `403 forbidden`.
#[tokio::test]
async fn every_administrator_route_is_classified_for_the_recovery_sign_in() {
    let s = TestServer::new();
    s.set_up().await;
    let (_, table) = routes(&s.state);
    let admin_routes: Vec<(String, String)> = table
        .iter()
        .filter(|r| r.access == Access::Administrator)
        .map(|r| (r.method.to_string(), r.path.to_owned()))
        .collect();
    assert!(admin_routes.len() > 10, "{admin_routes:?}");
    let refused_passkeys: Vec<(&str, &str)> = PASSKEY_ROUTES_REFUSED_TO_RECOVERY
        .iter()
        .map(|(m, p, _)| (*m, *p))
        .collect();
    let recover: Vec<(&str, &str)> = RECOVER_ANOTHER_PERSON_ROUTES
        .iter()
        .map(|(m, p, _)| (*m, *p))
        .collect();
    let lists: [(&str, &[(&str, &str)]); 4] = [
        ("PASSKEY_ROUTES_REFUSED_TO_RECOVERY", &refused_passkeys),
        (
            "ADMIN_ROUTES_REFUSED_TO_RECOVERY",
            ADMIN_ROUTES_REFUSED_TO_RECOVERY,
        ),
        ("RECOVER_ANOTHER_PERSON_ROUTES", &recover),
        (
            "ADMIN_ROUTES_ALLOWED_FOR_RECOVERY",
            ADMIN_ROUTES_ALLOWED_FOR_RECOVERY,
        ),
    ];
    for (m, p) in &admin_routes {
        let found: Vec<&str> = lists
            .iter()
            .filter(|(_, list)| list.iter().any(|(lm, lp)| lm == m && lp == p))
            .map(|(name, _)| *name)
            .collect();
        assert_eq!(
            found.len(),
            1,
            "{m} {p} must be in exactly one recovery list, is in {found:?}"
        );
    }
    // No stale entries: every listed administrator route exists as one.
    for (name, list) in &lists[1..] {
        for (m, p) in *list {
            assert!(
                admin_routes.iter().any(|(am, ap)| am == m && ap == p),
                "{name}: {m} {p} is not an administrator route"
            );
        }
    }
    // The refused reads answer 403 forbidden to a recovery session.
    let mut a = s.client();
    let r = a
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": common::ADMIN_EMAIL, "password": common::ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    a.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    for (m, p) in ADMIN_ROUTES_REFUSED_TO_RECOVERY
        .iter()
        .filter(|(m, _)| *m == "GET")
    {
        let res = a
            .send(Method::GET, &common::concrete(p, "1"), None, &[])
            .await;
        assert_eq!(
            (res.status, res.code().as_str()),
            (StatusCode::FORBIDDEN, "forbidden"),
            "{m} {p} answered {}",
            res.body
        );
    }
}

/// A path of `ADMIN_ROUTES_REFUSED_TO_RECOVERY` with real-looking values, so a
/// refusal cannot be mistaken for a bad address or id.
fn refused_path(p: &str) -> String {
    let p = p
        .replace("{address}", "lee.chen@example.com")
        .replace("/app-passwords/{id}", "/app-passwords/7")
        .replace("/aliases/{id}", "/aliases/3")
        .replace("/quarantine/{id}", "/quarantine/11");
    common::concrete(&p, "1")
}

/// A valid body for each changing route of `ADMIN_ROUTES_REFUSED_TO_RECOVERY`
/// (none where the route takes none), so the refusal is the recovery rule and
/// not a rejected body.
fn refused_body(m: &str, p: &str) -> Option<serde_json::Value> {
    let body = match (m, p) {
        ("POST", "/admin/shared-mailboxes") => {
            json!({ "address": "support@example.com", "people": [] })
        }
        ("POST", "/admin/shared-mailboxes/{address}/people") => json!({ "add": [], "remove": [] }),
        ("PUT", "/admin/settings/mail-server") => {
            json!({ "kind": "mailcow", "host": "mx.example.com" })
        }
        ("POST", "/admin/single-sign-on/providers/{providerId}/invitations") => {
            json!({ "name": "Lee Park", "email": "lee@example.com" })
        }
        ("PUT", "/admin/single-sign-on/providers/{providerId}") => json!({
            "type": "generic", "buttonName": "Other SSO", "issuer": "https://idp.example.com",
            "clientId": "c", "scopes": ["openid", "email"], "emailClaim": "email",
            "newPeople": "create_automatically", "requireVerifiedEmail": true,
            "privateNetwork": false, "allowAdministrators": true, "removeIdentityLinks": true
        }),
        ("POST", "/admin/single-sign-on/providers/{providerId}/remove") => {
            json!({ "removeIdentityLinks": true })
        }
        ("POST", "/admin/mailcow/test") | ("PUT", "/admin/mailcow/connection") => json!({
            "address": "https://mail.example.com",
            "keySource": "new",
            "apiKey": "Some-Key-Value",
            "changesAllowed": false
        }),
        ("PUT", "/admin/mailcow/changes-allowed")
        | ("POST", "/admin/mailcow/mailboxes/{address}/link-to-me") => json!({ "allowed": true }),
        ("POST", "/admin/mailcow/mailboxes") => json!({
            "localPart": "ravi", "domain": "example.com", "name": "Ravi Patel",
            "quotaMib": 1024, "addPerson": false
        }),
        ("PUT", "/admin/mailcow/mailboxes/{address}") => json!({ "name": "Lee C." }),
        ("POST", "/admin/mailcow/mailboxes/{address}/state") => {
            json!({ "state": "sign_in_blocked" })
        }
        ("PUT", "/admin/mailcow/mailboxes/{address}/protocols") => {
            json!({ "imap": true, "pop3": false })
        }
        ("POST", "/admin/mailcow/mailboxes/{address}/app-passwords") => {
            json!({ "name": "Work Phone", "protocols": ["imap", "smtp"] })
        }
        (
            "POST",
            "/admin/mailcow/mailboxes/{address}/app-passwords/{id}/state"
            | "/admin/mailcow/aliases/{id}/state",
        ) => json!({ "active": false }),
        ("POST", "/admin/mailcow/aliases") => {
            json!({ "address": "jobs@example.com", "goto": ["dana@example.com"] })
        }
        ("PUT", "/admin/mailcow/aliases/{id}") => json!({ "goto": ["dana@example.com"] }),
        ("POST", "/admin/mailcow/queue/retry") => json!({}),
        ("POST", "/admin/people") => json!({ "email": "jonas@example.com", "name": "Jonas" }),
        ("POST", "/admin/people/{userId}/block") => {
            json!({ "blockSignIn": true, "blockMailcow": false })
        }
        _ => return None,
    };
    Some(body)
}

/// "Admins can recover everything" (2026-12-05) opened only the
/// recover-another-person routes. Every other refused administrator route that
/// changes something still answers `403 forbidden` to a recovery session, even
/// with a fresh "Confirm It Is You" and a valid body.
#[tokio::test]
async fn the_other_refused_administrator_changes_still_refuse_a_recovery_session() {
    let s = TestServer::new();
    s.set_up().await;
    let mut a = s.client();
    let r = a
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": common::ADMIN_EMAIL, "password": common::ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    a.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    a.confirm_password(common::ADMIN_PASSWORD).await;
    let mut sent = 0;
    for (m, p) in ADMIN_ROUTES_REFUSED_TO_RECOVERY
        .iter()
        .filter(|(m, _)| *m != "GET")
    {
        let method = Method::from_bytes(m.as_bytes()).unwrap();
        let body = refused_body(m, p);
        let res = a.send(method, &refused_path(p), body.as_ref(), &[]).await;
        assert_eq!(
            (res.status, res.code().as_str()),
            (StatusCode::FORBIDDEN, "forbidden"),
            "{m} {p} answered {}",
            res.body
        );
        sent += 1;
    }
    assert!(sent > 20, "{sent}");
}

#[tokio::test]
async fn every_route_is_in_the_openapi_document_and_vice_versa() {
    use utoipa::OpenApi;
    let s = TestServer::new();
    let (_, table) = routes(&s.state);
    let doc = serde_json::to_value(ApiDoc::openapi()).unwrap();
    let mut documented = BTreeSet::new();
    for (path, item) in doc["paths"].as_object().unwrap() {
        for method in item.as_object().unwrap().keys() {
            documented.insert((method.to_uppercase(), path.clone()));
        }
    }
    let registered: BTreeSet<(String, String)> = table
        .iter()
        .filter(|r| r.path != "/openapi.json")
        .map(|r| (r.method.to_string(), r.path.to_owned()))
        .collect();
    assert_eq!(registered, documented);
}

#[tokio::test]
async fn every_non_public_route_refuses_anonymous_requests() {
    let s = TestServer::new();
    let (_, table) = routes(&s.state);
    // Check before and after setup: setup routes answer 401 before, 409 after.
    for phase in ["before setup", "after setup"] {
        if phase == "after setup" {
            s.set_up().await;
        }
        for r in table.iter().filter(|r| r.access != Access::Public) {
            let mut c = s.client();
            let body = (r.method != Method::GET).then(|| json!({}));
            let res = c
                .send(
                    r.method.clone(),
                    &common::concrete(r.path, "1"),
                    body.as_ref(),
                    &[],
                )
                .await;
            let ok = match r.access {
                Access::SetupSession => {
                    matches!(res.status, StatusCode::UNAUTHORIZED | StatusCode::CONFLICT)
                }
                _ => res.status == StatusCode::UNAUTHORIZED && res.code() == "unauthenticated",
            };
            assert!(
                ok,
                "{phase}: {} {} answered {} {}",
                r.method, r.path, res.status, res.body
            );
        }
    }
}

#[tokio::test]
async fn a_forged_session_cookie_is_rejected_everywhere() {
    let s = TestServer::new();
    s.set_up().await;
    let (_, table) = routes(&s.state);
    for r in table.iter().filter(|r| {
        matches!(
            r.access,
            Access::SignedIn | Access::Administrator | Access::Mail
        )
    }) {
        let mut c = s.client();
        c.cookies
            .insert("__Host-wemailit_session".into(), "A".repeat(43));
        let res = c
            .send(r.method.clone(), &common::concrete(r.path, "1"), None, &[])
            .await;
        assert_eq!(
            res.status,
            StatusCode::UNAUTHORIZED,
            "{} {}",
            r.method,
            r.path
        );
    }
}

/// The reviewed routes of a linked desktop app: its check-in and signing in
/// again. Adding one means adding it here, in review; `tests/devices.rs`
/// covers them.
const DEVICE: &[(&str, &str)] = &[
    ("POST", "/device/check-in"),
    ("POST", "/device/sign-in-requests"),
];

#[tokio::test]
async fn device_routes_are_exactly_the_reviewed_list() {
    let s = TestServer::new();
    let (_, table) = routes(&s.state);
    let found: BTreeSet<(String, String)> = table
        .iter()
        .filter(|r| r.access == Access::Device)
        .map(|r| (r.method.to_string(), r.path.to_owned()))
        .collect();
    let expected: BTreeSet<(String, String)> = DEVICE
        .iter()
        .map(|(m, p)| ((*m).to_owned(), (*p).to_owned()))
        .collect();
    assert_eq!(found, expected);
}

/// Signed-in people who are not administrators get 403 on every administrator route.
#[tokio::test]
async fn non_administrators_get_403_on_every_admin_route() {
    let s = TestServer::new();
    s.set_up().await;
    s.add_user("user@example.com", common::USER_PASSWORD).await;
    let mut u = s.client();
    assert_eq!(
        u.login("user@example.com", common::USER_PASSWORD)
            .await
            .status,
        StatusCode::OK
    );
    let (_, table) = routes(&s.state);
    let admin_routes: Vec<_> = table
        .iter()
        .filter(|r| r.access == Access::Administrator)
        .collect();
    assert!(admin_routes.len() >= 8);
    for r in admin_routes {
        let body = (r.method != Method::GET).then(|| json!({}));
        let res = u
            .send(
                r.method.clone(),
                &common::concrete(r.path, "1"),
                body.as_ref(),
                &[],
            )
            .await;
        assert_eq!(
            (res.status, res.code().as_str()),
            (StatusCode::FORBIDDEN, "forbidden"),
            "{} {} answered {}",
            r.method,
            r.path,
            res.body
        );
    }
    // Nothing was changed or recorded by the refused calls.
    let mut a = s.client();
    a.login(common::ADMIN_EMAIL, common::ADMIN_PASSWORD).await;
    let log = a.get("/api/v1/admin/audit-log?limit=200").await.json();
    assert!(!log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["action"].as_str().unwrap().starts_with("settings.")));
}

/// Every response under `/api/v1` from the fully built application comes from the
/// classified route table: listed routes, wrong methods and unknown paths alike.
#[tokio::test]
async fn every_api_response_of_the_full_app_is_classified() {
    let s = TestServer::new();
    let (_, table) = routes(&s.state);
    let mut paths: Vec<String> = table
        .iter()
        .map(|r| common::concrete(r.path, "1"))
        .collect();
    paths.extend(["/api/v1", "/api/v1/", "/api/v1/nope", "/api/v1/admin/x/y"].map(String::from));
    // The single sign-on routes and unknown paths below their prefix.
    paths.extend(
        [
            "/auth/oidc/example-sso/start",
            "/auth/oidc/example-sso/callback",
            "/auth/oidc/nope",
            "/auth/oidc/x/y/z",
        ]
        .map(String::from),
    );
    for phase in ["before setup", "after setup"] {
        if phase == "after setup" {
            s.set_up().await;
        }
        for path in &paths {
            for method in [
                Method::GET,
                Method::POST,
                Method::PUT,
                Method::DELETE,
                Method::PATCH,
            ] {
                let mut c = s.client();
                let body = (method != Method::GET).then(|| json!({}));
                let res = c.send(method.clone(), path, body.as_ref(), &[]).await;
                assert_ne!(
                    res.status,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "{phase}: {method} {path}: {}",
                    res.body
                );
            }
        }
    }
}

/// A route mounted under `/api/v1` outside the route table (so without an access
/// class) is refused by the application-wide check.
#[tokio::test]
async fn a_route_outside_the_table_is_refused() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;
    let rogue = axum::Router::new()
        .route("/api/v1/rogue", axum::routing::get(|| async { "secret" }))
        .route(
            "/auth/oidc/rogue",
            axum::routing::get(|| async { "secret" }),
        )
        .route("/elsewhere", axum::routing::get(|| async { "fine" }))
        .layer(axum::middleware::from_fn(
            wemailit_server::api::require_classified,
        ));
    let res = rogue
        .clone()
        .oneshot(
            Request::get("/auth/oidc/rogue")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let res = rogue
        .clone()
        .oneshot(Request::get("/api/v1/rogue").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let res = rogue
        .oneshot(Request::get("/elsewhere").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}
