//! In-memory throttling of sign-in, password-change and setup-code attempts.
//!
//! Four mechanisms, each in its own namespace ([`Scope`]):
//!
//! - **Fixed windows** ([`WindowLimit`]): at most `max` events per window per key
//!   (a client address, or `"*"` for a server-wide ceiling). Client addresses are
//!   counted twice for IPv6: per /64 with the limit as given, and per /48 with the
//!   limit multiplied by [`Policies::ipv6_wide_factor`] (see [`crate::net`]).
//! - **Backoff locks** ([`BackoffPolicy`]): after `free_failures` consecutive
//!   failures for one key, the key is locked for `base * 2^(extra failures)` seconds,
//!   capped at `max`. Sign-in locks are keyed on the *pair* (account, client
//!   address), never on the account alone, so wrong passwords from one address never
//!   lock the real person out on another. A success clears the counter; failures are
//!   forgotten after `forget_after` seconds.
//! - **Token buckets** ([`BucketPolicy`]): a slow per-account verification budget.
//!   Every password check for an account from an address that has not signed in to
//!   it before takes a token (given back on success); when the bucket is empty such
//!   checks are refused until a token refills. Guessing from many addresses is thus
//!   limited per account, while known addresses are still verified.
//! - **Known addresses**: (account, address) pairs that signed in successfully, kept
//!   for [`Policies::known_address_ttl`] seconds.
//!
//! Accounts are keyed by the normalised email address *as typed*, whether or not
//! such an account exists, so every rule behaves identically for unknown addresses.
//!
//! The numbers live in [`Policies::default`]. State is per process and resets on
//! restart; WeMailIt runs as a single instance. Each scope's map is capped at
//! [`Policies::max_entries`]: when full, expired entries are dropped and then the
//! entries closest to expiry (a tenth of the map at once). Expired entries are also
//! swept from every map once a minute.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;

use crate::net::{throttle_key, wide_throttle_key};

/// Default upper bound on tracked keys per scope.
pub const MAX_ENTRIES: usize = 100_000;

/// Seconds between sweeps of expired entries.
pub const SWEEP_INTERVAL: i64 = 60;

/// At most `max` events per `window` seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowLimit {
    /// Events allowed per window.
    pub max: u32,
    /// Window length in seconds.
    pub window: i64,
}

/// Lockout with exponential backoff after repeated failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackoffPolicy {
    /// Failures allowed before the first lock.
    pub free_failures: u32,
    /// Length of the first lock in seconds.
    pub base: i64,
    /// Longest lock in seconds.
    pub max: i64,
    /// Seconds after the last failure when the counter resets.
    pub forget_after: i64,
}

impl BackoffPolicy {
    /// Lock length after `failures` consecutive failures, or 0 if not locked.
    pub fn lock_seconds(&self, failures: u32) -> i64 {
        if failures < self.free_failures {
            return 0;
        }
        let doublings = (failures - self.free_failures).min(30);
        self.base.saturating_mul(1i64 << doublings).min(self.max)
    }
}

/// A token bucket: `capacity` tokens, one more every `refill_every` seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BucketPolicy {
    /// Tokens when full.
    pub capacity: u32,
    /// Seconds per refilled token.
    pub refill_every: i64,
}

/// The throttling numbers for every protected operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policies {
    /// `POST /auth/login`: all attempts per client address.
    pub login_ip_attempts: WindowLimit,
    /// `POST /auth/login`: failed attempts per client address.
    pub login_ip_failures: WindowLimit,
    /// `POST /auth/login`: lock per (account, client address).
    pub login_pair: BackoffPolicy,
    /// `POST /auth/login`: per-account budget for addresses not known for the account.
    pub login_account_budget: BucketPolicy,
    /// `POST /auth/recovery`: all attempts per client address.
    pub recovery_ip_attempts: WindowLimit,
    /// `POST /auth/recovery`: lock per (account, client address).
    pub recovery_pair: BackoffPolicy,
    /// `POST /auth/recovery`: per-account budget for unknown addresses.
    pub recovery_account_budget: BucketPolicy,
    /// `POST /auth/password`: wrong current passwords per signed-in user. Anonymous
    /// failures never count here.
    pub password_change: BackoffPolicy,
    /// Server-wide ceiling on password checks for anonymous requests (sign-in and
    /// recovery) from addresses not known for the account.
    pub unauthenticated_verifications: WindowLimit,
    /// `POST /setup/session`: all attempts per client address.
    pub setup_ip_attempts: WindowLimit,
    /// `POST /setup/mail-server/detect` (Detect Settings): detections per
    /// setup session. Each one connects to four services of the host typed.
    pub setup_detect_session: WindowLimit,
    /// `POST /setup/mail-server/detect`: detections per client address.
    pub setup_detect_ip: WindowLimit,
    /// `POST /setup/mail-server/detect`: detections server-wide. Ten times the
    /// per-session and per-address limits, so one setup session or address
    /// cannot use it up for everyone.
    pub setup_detect_global: WindowLimit,
    /// `POST /setup/mail-server/look-up` (Look Up): lookups per setup
    /// session. Each one fetches at most two addresses of the domain typed.
    pub setup_lookup_session: WindowLimit,
    /// `POST /setup/mail-server/look-up`: lookups per client address.
    pub setup_lookup_ip: WindowLimit,
    /// `POST /setup/mail-server/look-up`: lookups server-wide.
    pub setup_lookup_global: WindowLimit,
    /// `POST /mail/.../sync`: sync requests per signed-in user.
    pub mail_sync: WindowLimit,
    /// `POST /mail/accounts/{accountId}/send`: messages sent per signed-in user.
    pub mail_send: WindowLimit,
    /// `POST /mail/accounts/{accountId}/send`: recipients (To, Cc and Bcc
    /// together) per signed-in user.
    pub mail_send_recipients: WindowLimit,
    /// `POST /mail/search`: searches per signed-in user.
    pub mail_search: WindowLimit,
    /// `POST /mail/search/server`: searches on the mail server per
    /// signed-in user (each asks the mail server for up to a minute; the
    /// screens send one per account of the scope).
    pub mail_server_search: WindowLimit,
    /// `GET /mail/messages/{messageId}/attachments/{index}`: downloads per
    /// signed-in user.
    pub mail_download: WindowLimit,
    /// `POST /mail/folders/{folderId}/flags` and `.../move`: mail actions per
    /// signed-in user (marking a message read when it is opened counts too).
    pub mail_action: WindowLimit,
    /// Draft saves and Drafts folder changes (`POST
    /// /mail/accounts/{accountId}/drafts`, `POST .../drafts-folder`) per
    /// signed-in user. Autosave makes at most about one save a minute per
    /// open draft.
    pub mail_drafts: WindowLimit,
    /// Drafts folder reads and drafts opened for editing (`GET
    /// /mail/accounts/{accountId}/drafts-folder`, `GET
    /// /mail/messages/{messageId}/draft`) per signed-in user: a window of
    /// their own, so looking up the folder or opening drafts never uses up
    /// the saves.
    pub mail_drafts_read: WindowLimit,
    /// `POST /mail/messages/{messageId}/images` (Load Images): loads per
    /// signed-in user. Each load may make up to 50 requests to other sites,
    /// so this is lower than the other mail limits.
    pub mail_images: WindowLimit,
    /// Pictures sent inside messages: `GET /mail/messages/{messageId}/pictures`
    /// and its pictures and Save All ZIP, and the always-load senders
    /// (`/mail/trusted-senders`, `POST .../trusted-sender`), per signed-in
    /// user. A message's tiles each fetch their picture, so this is higher
    /// than the attachment downloads; the pictures and the ZIP also take a
    /// download slot.
    pub mail_pictures: WindowLimit,
    /// Reading and saving filter rules (`/mail/accounts/{accountId}/filters`)
    /// and saving the vacation reply (`PUT /mail/accounts/{accountId}/vacation`)
    /// per signed-in user. Each request signs in to the mail server's filter
    /// service (ManageSieve), so this is low: a page load and a few saves a
    /// minute are far below it.
    pub mail_filters: WindowLimit,
    /// Reading the vacation reply (`GET /mail/accounts/{accountId}/vacation`)
    /// per signed-in user: a window of its own, so the mail window's reads
    /// of every account's reply (at each opening) never use up the saves,
    /// and Turn Off still works while reads are refused.
    pub mail_vacation_read: WindowLimit,
    /// Apply To Mail Already Here (`POST /mail/accounts/{accountId}/filters/apply`,
    /// counting and applying) per signed-in user. Each request may look at
    /// up to 50 000 stored messages and change up to 1000.
    pub mail_filter_apply: WindowLimit,
    /// Contacts reads (`/mail/address-books`, `/mail/contacts/query`, one
    /// contact, the sync status, the sender check and forgetting a recent
    /// address) per signed-in user. Nothing here asks a server: it bounds
    /// the store work.
    pub mail_contacts: WindowLimit,
    /// Address completion (`POST /mail/contacts/complete`) per signed-in
    /// user: one request per pause in typing.
    pub mail_contacts_complete: WindowLimit,
    /// Contacts syncs started (`POST /mail/accounts/{accountId}/contacts/sync`)
    /// per signed-in user; each finds and downloads address books.
    pub mail_contacts_sync: WindowLimit,
    /// Contacts changes (new, changed, copied, deleted, restored, and
    /// exports) per signed-in user; each change is written to a mail server.
    pub mail_contacts_write: WindowLimit,
    /// Contacts and lists turned into recipients
    /// (`POST /mail/contacts/recipients`) per signed-in user. Each may look
    /// at up to 5,000 list members, so it has a window of its own, smaller
    /// than the reads'.
    pub mail_contacts_recipients: WindowLimit,
    /// Find Duplicates over a whole account
    /// (`GET /mail/accounts/{accountId}/contact-duplicates` without
    /// `contactId`) per signed-in user. Each compares up to 5,000 people, so
    /// it has a small window of its own.
    pub mail_contacts_duplicates: WindowLimit,
    /// Calendar reads and show/hide (`/mail/calendars`, events of a range,
    /// one event, the sync status) per signed-in user. Nothing here asks a
    /// server: it bounds the store and expansion work.
    pub mail_calendar: WindowLimit,
    /// Calendar syncs started (`POST /mail/accounts/{accountId}/calendars/sync`)
    /// per signed-in user; each finds and downloads calendars.
    pub mail_calendar_sync: WindowLimit,
    /// Calendar changes (new, changed and deleted events, restores,
    /// Settings → Calendar, reminders dismissed or snoozed) per signed-in
    /// user.
    pub mail_calendar_write: WindowLimit,
    /// Busy-time questions of the Scheduling Assistant (`POST
    /// /mail/calendars/{calendarId}/free-busy`) per signed-in user. Each one
    /// asks the person's mail server, so it is lower than the calendar reads;
    /// the assistant asks once when opened and again when the day or the
    /// people change.
    pub mail_calendar_free_busy: WindowLimit,
    /// Two-step verification codes and recovery codes (at sign-in, when turning
    /// it on, and in "Confirm It Is You"): lock per account, never per address,
    /// shared by every kind of code.
    pub two_step_codes: BackoffPolicy,
    /// Requests to the pending sign-in routes (`/auth/two-step/...`) per client
    /// address.
    pub two_step_ip_requests: WindowLimit,
    /// Single sign-on starts and returns (`/auth/oidc/...`) per client address.
    pub sso_ip_requests: WindowLimit,
    /// `POST /device-links` (a desktop app asks to be linked): requests per
    /// client address. Each one shows a code to someone signed in, so it is low.
    pub device_link_ip: WindowLimit,
    /// `POST /device-links/{requestId}/poll`: polls per client address. The app
    /// polls every few seconds while the person approves in the browser.
    pub device_poll_ip: WindowLimit,
    /// `GET /device-links/{requestId}` and its approve and cancel: per signed-in
    /// person, so request ids cannot be guessed.
    pub device_link_lookup: WindowLimit,
    /// `/device/...` (check-in and sign in again): requests per linked device.
    pub device_requests: WindowLimit,
    /// `/device/...` with a device token that matches no device: failed lookups
    /// per client address. Guessing a token is hopeless (256 bits); this only
    /// stops one address from making the server look up tokens without end.
    pub device_token_failures_ip: WindowLimit,
    /// Wrong link codes typed per signed-in person, across all requests (each
    /// request also cancels itself at its fifth wrong code).
    pub device_wrong_codes: WindowLimit,
    /// Link Mailbox and Replace Password (`POST /account/mailbox`, `PUT
    /// /account/mailbox/{accountId}/password`): mail passwords the mail server
    /// refused, per signed-in person and mailbox address (a success clears only
    /// that address). Each attempt is counted before the mail server is asked,
    /// given back only when the password was never checked. The same attempts
    /// also take from the address's `login_account_budget` and count in
    /// `unauthenticated_verifications`, the ceiling Mailbox Login shares.
    pub mailbox_link: BackoffPolicy,
    /// Link Mailbox, Replace Password and Unlink: requests per signed-in
    /// person (each may ask the mail server).
    pub mailbox_link_requests: WindowLimit,
    /// Single sign-on self-link starts and unlinks (`POST
    /// /account/sso/{providerId}/link` and `.../unlink`) per signed-in person.
    pub sso_self_link: WindowLimit,
    /// Passkey sign-in challenges (`POST /auth/passkey/begin`, the button and
    /// the browser's autofill list) per client address
    /// (design/mockups/passkeys.html, D17). Their own bucket: an autofill
    /// challenge is taken on every sign-in page load.
    pub passkey_challenges_ip: WindowLimit,
    /// Passkey requests of a signed-in person (starting a registration or a
    /// Confirm It Is You with a key, renaming, removing).
    pub passkey_requests: WindowLimit,
    /// IPv6 limits for the /48 network are this many times the /64 ones.
    pub ipv6_wide_factor: u32,
    /// How long a successful (account, address) pair stays known, in seconds.
    pub known_address_ttl: i64,
    /// Upper bound on tracked keys per scope.
    pub max_entries: usize,
}

impl WindowLimit {
    /// At most `max` events a minute.
    const fn per_minute(max: u32) -> Self {
        Self { max, window: 60 }
    }
}

impl Default for Policies {
    #[allow(clippy::too_many_lines)] // one entry per policy
    fn default() -> Self {
        Self {
            login_ip_attempts: WindowLimit {
                max: 60,
                window: 60,
            },
            login_ip_failures: WindowLimit {
                max: 30,
                window: 15 * 60,
            },
            login_pair: BackoffPolicy {
                free_failures: 5,
                base: 30,
                max: 15 * 60,
                forget_after: 24 * 3600,
            },
            login_account_budget: BucketPolicy {
                capacity: 20,
                refill_every: 180,
            },
            recovery_ip_attempts: WindowLimit {
                max: 10,
                window: 15 * 60,
            },
            recovery_pair: BackoffPolicy {
                free_failures: 3,
                base: 60,
                max: 60 * 60,
                forget_after: 24 * 3600,
            },
            recovery_account_budget: BucketPolicy {
                capacity: 10,
                refill_every: 360,
            },
            password_change: BackoffPolicy {
                free_failures: 5,
                base: 30,
                max: 15 * 60,
                forget_after: 24 * 3600,
            },
            unauthenticated_verifications: WindowLimit {
                max: 300,
                window: 60,
            },
            setup_ip_attempts: WindowLimit {
                max: 10,
                window: 15 * 60,
            },
            setup_detect_session: WindowLimit {
                max: 10,
                window: 15 * 60,
            },
            setup_detect_ip: WindowLimit {
                max: 10,
                window: 15 * 60,
            },
            setup_detect_global: WindowLimit {
                max: 100,
                window: 15 * 60,
            },
            setup_lookup_session: WindowLimit {
                max: 10,
                window: 15 * 60,
            },
            setup_lookup_ip: WindowLimit {
                max: 10,
                window: 15 * 60,
            },
            setup_lookup_global: WindowLimit {
                max: 100,
                window: 15 * 60,
            },
            mail_sync: WindowLimit {
                max: 20,
                window: 5 * 60,
            },
            mail_send: WindowLimit {
                max: 20,
                window: 10 * 60,
            },
            mail_send_recipients: WindowLimit {
                max: 200,
                window: 60 * 60,
            },
            mail_search: WindowLimit {
                max: 120,
                window: 60,
            },
            mail_server_search: WindowLimit {
                max: 20,
                window: 10 * 60,
            },
            mail_download: WindowLimit {
                max: 60,
                window: 60,
            },
            mail_action: WindowLimit {
                max: 120,
                window: 60,
            },
            mail_drafts: WindowLimit {
                max: 120,
                window: 10 * 60,
            },
            mail_drafts_read: WindowLimit {
                max: 600,
                window: 10 * 60,
            },
            mail_images: WindowLimit::per_minute(30),
            mail_pictures: WindowLimit::per_minute(300),
            mail_filters: WindowLimit::per_minute(30),
            mail_vacation_read: WindowLimit::per_minute(60),
            mail_filter_apply: WindowLimit::per_minute(20),
            mail_contacts: WindowLimit::per_minute(300),
            mail_contacts_complete: WindowLimit::per_minute(300),
            mail_contacts_sync: WindowLimit {
                max: 20,
                window: 5 * 60,
            },
            mail_contacts_write: WindowLimit::per_minute(60),
            mail_contacts_recipients: WindowLimit::per_minute(60),
            mail_contacts_duplicates: WindowLimit {
                max: 20,
                window: 5 * 60,
            },
            mail_calendar: WindowLimit::per_minute(300),
            mail_calendar_sync: WindowLimit {
                max: 20,
                window: 5 * 60,
            },
            mail_calendar_write: WindowLimit::per_minute(60),
            mail_calendar_free_busy: WindowLimit::per_minute(30),
            two_step_codes: BackoffPolicy {
                free_failures: 5,
                base: 30,
                max: 15 * 60,
                forget_after: 24 * 3600,
            },
            two_step_ip_requests: WindowLimit {
                max: 120,
                window: 60,
            },
            sso_ip_requests: WindowLimit {
                max: 30,
                window: 60,
            },
            device_link_ip: WindowLimit {
                max: 10,
                window: 15 * 60,
            },
            device_poll_ip: WindowLimit::per_minute(120),
            device_link_lookup: WindowLimit::per_minute(30),
            device_requests: WindowLimit::per_minute(30),
            device_token_failures_ip: WindowLimit::per_minute(20),
            device_wrong_codes: WindowLimit {
                max: 10,
                window: 15 * 60,
            },
            mailbox_link: BackoffPolicy {
                free_failures: 5,
                base: 30,
                max: 15 * 60,
                forget_after: 24 * 3600,
            },
            mailbox_link_requests: WindowLimit {
                max: 20,
                window: 15 * 60,
            },
            sso_self_link: WindowLimit {
                max: 10,
                window: 15 * 60,
            },
            passkey_challenges_ip: WindowLimit::per_minute(60),
            passkey_requests: WindowLimit {
                max: 30,
                window: 15 * 60,
            },
            ipv6_wide_factor: 8,
            known_address_ttl: 30 * 24 * 3600,
            max_entries: MAX_ENTRIES,
        }
    }
}

/// Which counter a key belongs to. Each scope has its own map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scope {
    /// Sign-in attempts per address.
    LoginIpAttempts,
    /// Failed sign-ins per address.
    LoginIpFailures,
    /// Failed sign-ins per (account, address).
    LoginPair,
    /// Sign-in budget per account.
    LoginAccountBudget,
    /// Recovery attempts per address.
    RecoveryIpAttempts,
    /// Failed recovery sign-ins per (account, address).
    RecoveryPair,
    /// Recovery budget per account.
    RecoveryAccountBudget,
    /// Wrong current passwords per signed-in user.
    PasswordChange,
    /// Server-wide anonymous password checks.
    UnauthenticatedVerifications,
    /// Setup code attempts per address.
    SetupIpAttempts,
    /// Detect Settings runs per setup session.
    SetupDetectSession,
    /// Detect Settings runs per address.
    SetupDetectIp,
    /// Detect Settings runs server-wide (one key).
    SetupDetectGlobal,
    /// Look Up (mail settings) runs per setup session.
    SetupLookupSession,
    /// Look Up runs per address.
    SetupLookupIp,
    /// Look Up runs server-wide (one key).
    SetupLookupGlobal,
    /// Mail sync requests per signed-in user.
    MailSync,
    /// Messages sent per signed-in user.
    MailSend,
    /// Recipients of sent messages per signed-in user.
    MailSendRecipients,
    /// Mail searches per signed-in user.
    MailSearch,
    /// Searches on the mail server per signed-in user.
    MailServerSearch,
    /// Attachment downloads per signed-in user.
    MailDownload,
    /// Mail actions (flags, moves) per signed-in user.
    MailAction,
    /// Draft saves and Drafts folder changes per signed-in user.
    MailDrafts,
    /// Drafts folder reads and drafts opened per signed-in user.
    MailDraftsRead,
    /// Load Images requests per signed-in user.
    MailImages,
    /// Pictures sent inside messages (lists, pictures, Save All) and
    /// Always Load From This Sender changes per signed-in user.
    MailPictures,
    /// Filter reads and saves, and vacation reply saves, per signed-in user.
    MailFilters,
    /// Vacation reply reads per signed-in user.
    MailVacationRead,
    /// Apply To Mail Already Here requests per signed-in user.
    MailFilterApply,
    /// Contacts reads per signed-in user.
    MailContacts,
    /// Address completions per signed-in user.
    MailContactsComplete,
    /// Contacts syncs started per signed-in user.
    MailContactsSync,
    /// Contacts changes and exports per signed-in user.
    MailContactsWrite,
    /// Contacts and lists turned into recipients per signed-in user.
    MailContactsRecipients,
    /// Find Duplicates over a whole account per signed-in user.
    MailContactsDuplicates,
    /// Calendar reads per signed-in user.
    MailCalendar,
    /// Calendar syncs started per signed-in user.
    MailCalendarSync,
    /// Calendar changes per signed-in user.
    MailCalendarWrite,
    /// Busy-time questions (Scheduling Assistant) per signed-in user.
    MailCalendarFreeBusy,
    /// Wrong two-step codes and recovery codes per account.
    TwoStepCodes,
    /// Pending sign-in requests per address.
    TwoStepIpRequests,
    /// Single sign-on starts and returns per address.
    SsoIpRequests,
    /// Desktop app link requests per address.
    DeviceLinkIp,
    /// Desktop app link polls per address.
    DevicePollIp,
    /// Link request lookups, approvals and cancels per signed-in person.
    DeviceLinkLookup,
    /// Wrong link codes per signed-in person, across requests.
    DeviceWrongCodes,
    /// Requests per linked desktop app.
    DeviceRequests,
    /// Unknown device tokens per address.
    DeviceTokenIp,
    /// Refused mail passwords at Link Mailbox per signed-in person.
    MailboxLink,
    /// Link Mailbox requests per signed-in person.
    MailboxLinkRequests,
    /// Single sign-on self-link starts and unlinks per signed-in person.
    SsoSelfLink,
    /// Passkey sign-in challenges per address.
    PasskeyChallengeIp,
    /// Passkey requests per signed-in person.
    PasskeyRequests,
    /// (account, address) pairs with a successful sign-in.
    KnownAddress,
}

/// Something stored in a throttle map that stops mattering at some point.
trait Expiring {
    fn expires_at(&self) -> i64;
}

#[derive(Debug, Clone, Copy)]
struct Window {
    start: i64,
    count: u32,
    span: i64,
}

impl Expiring for Window {
    fn expires_at(&self) -> i64 {
        self.start + self.span
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Backoff {
    failures: u32,
    last_failure: i64,
    locked_until: i64,
    forget_after: i64,
}

impl Expiring for Backoff {
    fn expires_at(&self) -> i64 {
        self.locked_until.max(self.last_failure + self.forget_after)
    }
}

#[derive(Debug, Clone, Copy)]
struct Bucket {
    tokens: u32,
    /// Time up to which refills have been credited.
    credited: i64,
    policy: BucketPolicy,
}

impl Bucket {
    fn refill(&mut self, now: i64) {
        let every = self.policy.refill_every.max(1);
        let elapsed = (now - self.credited).max(0);
        let add = elapsed / every;
        let room = i64::from(self.policy.capacity.saturating_sub(self.tokens));
        if add >= room {
            self.tokens = self.policy.capacity;
            self.credited = now;
        } else {
            // `add < room <= u32::MAX`.
            self.tokens += u32::try_from(add).unwrap_or(0);
            self.credited += add * every;
        }
    }
}

impl Expiring for Bucket {
    fn expires_at(&self) -> i64 {
        // Once full again, the entry carries no information.
        let missing = i64::from(self.policy.capacity.saturating_sub(self.tokens));
        self.credited + missing * self.policy.refill_every
    }
}

#[derive(Debug, Clone, Copy)]
struct Known {
    until: i64,
}

impl Expiring for Known {
    fn expires_at(&self) -> i64 {
        self.until
    }
}

/// One scope's entries.
#[derive(Debug)]
struct Table<T> {
    map: HashMap<String, T>,
}

impl<T> Default for Table<T> {
    fn default() -> Self {
        Self {
            map: HashMap::new(),
        }
    }
}

impl<T: Expiring> Table<T> {
    fn sweep(&mut self, now: i64) {
        self.map.retain(|_, e| e.expires_at() > now);
    }

    /// Makes room for one more key: drops expired entries, then the tenth of the
    /// entries closest to expiry. Never clears the map.
    fn make_room(&mut self, key: &str, cap: usize, now: i64) {
        if self.map.len() < cap || self.map.contains_key(key) {
            return;
        }
        self.sweep(now);
        if self.map.len() < cap {
            return;
        }
        let mut expiries: Vec<i64> = self.map.values().map(Expiring::expires_at).collect();
        let n = (cap / 10).max(1).min(expiries.len());
        let (_, cutoff, _) = expiries.select_nth_unstable(n - 1);
        let cutoff = *cutoff;
        let mut removed = 0;
        self.map.retain(|_, e| {
            if removed < n && e.expires_at() <= cutoff {
                removed += 1;
                false
            } else {
                true
            }
        });
    }
}

#[derive(Debug, Default)]
struct State {
    windows: HashMap<Scope, Table<Window>>,
    backoffs: HashMap<Scope, Table<Backoff>>,
    buckets: HashMap<Scope, Table<Bucket>>,
    known: Table<Known>,
    last_sweep: i64,
}

impl State {
    fn sweep(&mut self, now: i64) {
        for t in self.windows.values_mut() {
            t.sweep(now);
        }
        for t in self.backoffs.values_mut() {
            t.sweep(now);
        }
        for t in self.buckets.values_mut() {
            t.sweep(now);
        }
        self.known.sweep(now);
        self.last_sweep = now;
    }
}

/// Seconds the client should wait before retrying.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryAfter(pub i64);

/// A failure counted in advance by [`Throttle::reserve_failure`]: it stands
/// unless given back with [`Throttle::release_failure`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReservedFailure {
    before: Option<Backoff>,
    after: Backoff,
    /// The lock this failure started, in seconds, if it started one.
    pub lock: Option<i64>,
}

/// An event counted in advance by [`Throttle::reserve_ip`]: it stands unless
/// given back with [`Throttle::release_ip`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReservedEvent {
    at: i64,
}

/// The throttle state.
#[derive(Debug, Default)]
pub struct Throttle {
    /// The numbers in force.
    pub policies: Policies,
    state: Mutex<State>,
}

impl Throttle {
    /// A throttle with the given numbers.
    pub fn new(policies: Policies) -> Self {
        Self {
            policies,
            state: Mutex::default(),
        }
    }

    /// Locks the state and sweeps expired entries if a sweep is due.
    fn lock(&self, now: i64) -> std::sync::MutexGuard<'_, State> {
        // A poisoned lock only means another request panicked while holding it; the
        // counters are still usable.
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if now - st.last_sweep >= SWEEP_INTERVAL {
            st.sweep(now);
        }
        st
    }

    fn cap(&self) -> usize {
        self.policies.max_entries.max(1)
    }

    /// Number of tracked keys in `scope` (for tests and diagnostics).
    pub fn len(&self, scope: Scope, now: i64) -> usize {
        let st = self.lock(now);
        match scope {
            Scope::KnownAddress => st.known.map.len(),
            s => {
                st.windows.get(&s).map_or(0, |t| t.map.len())
                    + st.backoffs.get(&s).map_or(0, |t| t.map.len())
                    + st.buckets.get(&s).map_or(0, |t| t.map.len())
            }
        }
    }

    /// Whether nothing is tracked in `scope`.
    pub fn is_empty(&self, scope: Scope, now: i64) -> bool {
        self.len(scope, now) == 0
    }

    /// Refuses if the window for `key` is full.
    fn window_check(
        st: &State,
        scope: Scope,
        key: &str,
        limit: WindowLimit,
        now: i64,
    ) -> Result<(), RetryAfter> {
        Self::window_check_n(st, scope, key, limit, 1, now)
    }

    /// Refuses if `n` more events do not fit in the window for `key`. More than
    /// `limit.max` events never fit; they are refused for a whole window.
    fn window_check_n(
        st: &State,
        scope: Scope,
        key: &str,
        limit: WindowLimit,
        n: u32,
        now: i64,
    ) -> Result<(), RetryAfter> {
        let current = st.windows.get(&scope).and_then(|t| t.map.get(key));
        match current {
            Some(w) if now - w.start < limit.window && w.count.saturating_add(n) > limit.max => {
                Err(RetryAfter((w.start + limit.window - now).max(1)))
            }
            _ if n > limit.max => Err(RetryAfter(limit.window.max(1))),
            _ => Ok(()),
        }
    }

    fn window_count(&self, st: &mut State, scope: Scope, key: &str, limit: WindowLimit, now: i64) {
        self.window_count_n(st, scope, key, limit, 1, now);
    }

    fn window_count_n(
        &self,
        st: &mut State,
        scope: Scope,
        key: &str,
        limit: WindowLimit,
        n: u32,
        now: i64,
    ) {
        let cap = self.cap();
        let table = st.windows.entry(scope).or_default();
        table.make_room(key, cap, now);
        let w = table.map.entry(key.to_owned()).or_insert(Window {
            start: now,
            count: 0,
            span: limit.window,
        });
        if now - w.start >= limit.window {
            *w = Window {
                start: now,
                count: 0,
                span: limit.window,
            };
        }
        w.count = w.count.saturating_add(n);
    }

    /// Checks whether `n` more events fit in the window for `key`, without
    /// counting them (see [`Throttle::count_n`]).
    ///
    /// # Errors
    ///
    /// [`RetryAfter`] when they do not fit.
    pub fn check_n(
        &self,
        scope: Scope,
        key: &str,
        limit: WindowLimit,
        n: u32,
        now: i64,
    ) -> Result<(), RetryAfter> {
        let st = self.lock(now);
        Self::window_check_n(&st, scope, key, limit, n, now)
    }

    /// Counts `n` events for `key` without refusing them. Used after
    /// [`Throttle::check_n`] when the counted operation can only run once per key
    /// at a time, so the check cannot race.
    pub fn count_n(&self, scope: Scope, key: &str, limit: WindowLimit, n: u32, now: i64) {
        let mut st = self.lock(now);
        self.window_count_n(&mut st, scope, key, limit, n, now);
    }

    /// Counts one event against `limit` for `key` and refuses it if the window is
    /// full (refused events are not counted).
    ///
    /// # Errors
    ///
    /// [`RetryAfter`] when the limit is reached.
    pub fn hit(
        &self,
        scope: Scope,
        key: &str,
        limit: WindowLimit,
        now: i64,
    ) -> Result<(), RetryAfter> {
        let mut st = self.lock(now);
        Self::window_check(&st, scope, key, limit, now)?;
        self.window_count(&mut st, scope, key, limit, now);
        Ok(())
    }

    /// Checks a window without counting.
    ///
    /// # Errors
    ///
    /// [`RetryAfter`] when the limit is reached.
    pub fn check(
        &self,
        scope: Scope,
        key: &str,
        limit: WindowLimit,
        now: i64,
    ) -> Result<(), RetryAfter> {
        let st = self.lock(now);
        Self::window_check(&st, scope, key, limit, now)
    }

    fn ip_keys(&self, ip: IpAddr, limit: WindowLimit) -> Vec<(String, WindowLimit)> {
        let mut keys = vec![(throttle_key(ip), limit)];
        if let Some(wide) = wide_throttle_key(ip) {
            keys.push((
                wide,
                WindowLimit {
                    max: limit
                        .max
                        .saturating_mul(self.policies.ipv6_wide_factor.max(1)),
                    window: limit.window,
                },
            ));
        }
        keys
    }

    /// [`Throttle::hit`] for a client address: its /64 (or IPv4 address) and, for
    /// IPv6, its /48 with the wider limit.
    ///
    /// # Errors
    ///
    /// [`RetryAfter`] when either limit is reached.
    pub fn hit_ip(
        &self,
        scope: Scope,
        ip: IpAddr,
        limit: WindowLimit,
        now: i64,
    ) -> Result<(), RetryAfter> {
        let keys = self.ip_keys(ip, limit);
        let mut st = self.lock(now);
        for (k, l) in &keys {
            Self::window_check(&st, scope, k, *l, now)?;
        }
        for (k, l) in &keys {
            self.window_count(&mut st, scope, k, *l, now);
        }
        Ok(())
    }

    /// Counts an event for a client address without refusing it.
    pub fn count_ip(&self, scope: Scope, ip: IpAddr, limit: WindowLimit, now: i64) {
        let keys = self.ip_keys(ip, limit);
        let mut st = self.lock(now);
        for (k, l) in &keys {
            self.window_count(&mut st, scope, k, *l, now);
        }
    }

    /// [`Throttle::check`] for a client address.
    ///
    /// # Errors
    ///
    /// [`RetryAfter`] when either limit is reached.
    pub fn check_ip(
        &self,
        scope: Scope,
        ip: IpAddr,
        limit: WindowLimit,
        now: i64,
    ) -> Result<(), RetryAfter> {
        let keys = self.ip_keys(ip, limit);
        let st = self.lock(now);
        for (k, l) in &keys {
            Self::window_check(&st, scope, k, *l, now)?;
        }
        Ok(())
    }

    /// Refuses while `key` is locked.
    ///
    /// # Errors
    ///
    /// [`RetryAfter`] while locked.
    pub fn check_lock(&self, scope: Scope, key: &str, now: i64) -> Result<(), RetryAfter> {
        let st = self.lock(now);
        match st.backoffs.get(&scope).and_then(|t| t.map.get(key)) {
            Some(b) if b.locked_until > now => Err(RetryAfter(b.locked_until - now)),
            _ => Ok(()),
        }
    }

    /// Records a failure for `key`. Returns the lock length in seconds if this
    /// failure started a lock.
    pub fn failure(&self, scope: Scope, key: &str, policy: BackoffPolicy, now: i64) -> Option<i64> {
        let cap = self.cap();
        let mut st = self.lock(now);
        let table = st.backoffs.entry(scope).or_default();
        table.make_room(key, cap, now);
        let b = table.map.entry(key.to_owned()).or_insert(Backoff {
            failures: 0,
            last_failure: now,
            locked_until: 0,
            forget_after: policy.forget_after,
        });
        if now - b.last_failure >= policy.forget_after {
            b.failures = 0;
        }
        b.failures = b.failures.saturating_add(1);
        b.last_failure = now;
        let lock = policy.lock_seconds(b.failures);
        if lock > 0 {
            b.locked_until = now + lock;
            Some(lock)
        } else {
            None
        }
    }

    /// Checks the lock of `key` and counts a failure for it **in one step**, at the
    /// start of an attempt: concurrent attempts each see the failures of the ones
    /// still running, so a burst of parallel guesses cannot all pass the check
    /// before any is counted. The failure stands (the attempt failed, or ended
    /// without a clear outcome) unless the attempt gives it back with
    /// [`Throttle::release_failure`] or clears the counter with
    /// [`Throttle::success`].
    ///
    /// # Errors
    ///
    /// [`RetryAfter`] while locked (nothing is counted).
    pub fn reserve_failure(
        &self,
        scope: Scope,
        key: &str,
        policy: BackoffPolicy,
        now: i64,
    ) -> Result<ReservedFailure, RetryAfter> {
        let cap = self.cap();
        let mut st = self.lock(now);
        let table = st.backoffs.entry(scope).or_default();
        let before = table.map.get(key).copied();
        if let Some(b) = before.filter(|b| b.locked_until > now) {
            return Err(RetryAfter(b.locked_until - now));
        }
        table.make_room(key, cap, now);
        let b = table.map.entry(key.to_owned()).or_insert(Backoff {
            failures: 0,
            last_failure: now,
            locked_until: 0,
            forget_after: policy.forget_after,
        });
        if now - b.last_failure >= policy.forget_after {
            b.failures = 0;
        }
        b.failures = b.failures.saturating_add(1);
        b.last_failure = now;
        let lock = policy.lock_seconds(b.failures);
        if lock > 0 {
            b.locked_until = now + lock;
        }
        Ok(ReservedFailure {
            before,
            after: *b,
            lock: (lock > 0).then_some(lock),
        })
    }

    /// Gives back a failure counted by [`Throttle::reserve_failure`] when the
    /// attempt turned out not to be a guess (the password was never checked).
    /// If nothing else changed the entry since, it is restored exactly; otherwise
    /// one failure is taken off, and a lock this failure started is lifted unless
    /// the remaining failures still call for one.
    pub fn release_failure(
        &self,
        scope: Scope,
        key: &str,
        reserved: ReservedFailure,
        policy: BackoffPolicy,
        now: i64,
    ) {
        let mut st = self.lock(now);
        let Some(table) = st.backoffs.get_mut(&scope) else {
            return;
        };
        let Some(b) = table.map.get_mut(key) else {
            return;
        };
        if *b == reserved.after {
            match reserved.before {
                Some(before) => *b = before,
                None => {
                    table.map.remove(key);
                }
            }
            return;
        }
        b.failures = b.failures.saturating_sub(1);
        if policy.lock_seconds(b.failures) == 0 && b.locked_until == reserved.after.locked_until {
            b.locked_until = reserved.before.map_or(0, |p| p.locked_until);
        }
    }

    /// [`Throttle::hit_ip`] (check and count in one step) for an event that may
    /// be given back with [`Throttle::release_ip`].
    ///
    /// # Errors
    ///
    /// [`RetryAfter`] when either limit is reached (nothing is counted).
    pub fn reserve_ip(
        &self,
        scope: Scope,
        ip: IpAddr,
        limit: WindowLimit,
        now: i64,
    ) -> Result<ReservedEvent, RetryAfter> {
        self.hit_ip(scope, ip, limit, now)?;
        Ok(ReservedEvent { at: now })
    }

    /// Gives back an event counted by [`Throttle::reserve_ip`], if its window is
    /// still the current one.
    pub fn release_ip(
        &self,
        scope: Scope,
        ip: IpAddr,
        limit: WindowLimit,
        reserved: ReservedEvent,
        now: i64,
    ) {
        let keys = self.ip_keys(ip, limit);
        let mut st = self.lock(now);
        let Some(table) = st.windows.get_mut(&scope) else {
            return;
        };
        for (k, _) in &keys {
            if let Some(w) = table.map.get_mut(k) {
                if w.start <= reserved.at && reserved.at < w.start + w.span {
                    w.count = w.count.saturating_sub(1);
                }
            }
        }
    }

    /// Clears `key`'s failure counter after a success.
    pub fn success(&self, scope: Scope, key: &str, now: i64) {
        let mut st = self.lock(now);
        if let Some(t) = st.backoffs.get_mut(&scope) {
            t.map.remove(key);
        }
    }

    /// Takes a token from `key`'s bucket.
    ///
    /// # Errors
    ///
    /// [`RetryAfter`] (until the next token) when the bucket is empty.
    pub fn take(
        &self,
        scope: Scope,
        key: &str,
        policy: BucketPolicy,
        now: i64,
    ) -> Result<(), RetryAfter> {
        let cap = self.cap();
        let mut st = self.lock(now);
        let table = st.buckets.entry(scope).or_default();
        table.make_room(key, cap, now);
        let b = table.map.entry(key.to_owned()).or_insert(Bucket {
            tokens: policy.capacity,
            credited: now,
            policy,
        });
        b.refill(now);
        if b.tokens == 0 {
            return Err(RetryAfter((b.credited + policy.refill_every - now).max(1)));
        }
        b.tokens -= 1;
        Ok(())
    }

    /// Gives back a token taken with [`Throttle::take`].
    pub fn refund(&self, scope: Scope, key: &str, now: i64) {
        let mut st = self.lock(now);
        if let Some(b) = st.buckets.get_mut(&scope).and_then(|t| t.map.get_mut(key)) {
            b.refill(now);
            b.tokens = (b.tokens + 1).min(b.policy.capacity);
        }
    }

    /// Whether `key` (an account and address pair) signed in successfully recently.
    pub fn is_known(&self, key: &str, now: i64) -> bool {
        self.lock(now)
            .known
            .map
            .get(key)
            .is_some_and(|k| k.until > now)
    }

    /// Remembers a successful sign-in for `key`.
    pub fn mark_known(&self, key: &str, now: i64) {
        let cap = self.cap();
        let ttl = self.policies.known_address_ttl;
        let mut st = self.lock(now);
        st.known.make_room(key, cap, now);
        st.known
            .map
            .insert(key.to_owned(), Known { until: now + ttl });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: WindowLimit = WindowLimit { max: 3, window: 60 };

    #[test]
    fn window_limit() {
        let t = Throttle::default();
        for _ in 0..3 {
            t.hit(Scope::LoginIpAttempts, "a", LIMIT, 100).unwrap();
        }
        assert_eq!(
            t.hit(Scope::LoginIpAttempts, "a", LIMIT, 110),
            Err(RetryAfter(50))
        );
        assert!(t.check(Scope::LoginIpAttempts, "a", LIMIT, 110).is_err());
        // Other keys and scopes are independent.
        t.hit(Scope::LoginIpAttempts, "b", LIMIT, 110).unwrap();
        t.hit(Scope::SetupIpAttempts, "a", LIMIT, 110).unwrap();
        // A new window starts after the old one ends.
        t.hit(Scope::LoginIpAttempts, "a", LIMIT, 160).unwrap();
    }

    #[test]
    fn counted_budgets_check_n_events_at_once() {
        let t = Throttle::default();
        let limit = WindowLimit {
            max: 10,
            window: 100,
        };
        let k = "user";
        t.check_n(Scope::MailSendRecipients, k, limit, 10, 0)
            .unwrap();
        assert_eq!(
            t.check_n(Scope::MailSendRecipients, k, limit, 11, 0),
            Err(RetryAfter(100))
        );
        t.count_n(Scope::MailSendRecipients, k, limit, 7, 0);
        t.check_n(Scope::MailSendRecipients, k, limit, 3, 10)
            .unwrap();
        assert_eq!(
            t.check_n(Scope::MailSendRecipients, k, limit, 4, 10),
            Err(RetryAfter(90))
        );
        // A new window starts after the old one ends.
        t.check_n(Scope::MailSendRecipients, k, limit, 10, 100)
            .unwrap();
    }

    #[test]
    fn ipv6_is_also_counted_per_48() {
        let t = Throttle::new(Policies {
            ipv6_wide_factor: 2,
            ..Policies::default()
        });
        let limit = WindowLimit { max: 2, window: 60 };
        // Four different /64s inside one /48: the /48 allows 2 * 2 events.
        for i in 0..4 {
            let ip: IpAddr = format!("2001:db8:1:{i}::1").parse().unwrap();
            t.hit_ip(Scope::LoginIpAttempts, ip, limit, 100).unwrap();
        }
        let ip: IpAddr = "2001:db8:1:99::1".parse().unwrap();
        assert!(t.hit_ip(Scope::LoginIpAttempts, ip, limit, 100).is_err());
        // Another /48 is unaffected.
        let other: IpAddr = "2001:db8:2::1".parse().unwrap();
        t.hit_ip(Scope::LoginIpAttempts, other, limit, 100).unwrap();
    }

    #[test]
    fn reserved_failures_are_seen_by_parallel_attempts_and_can_be_given_back() {
        let t = Throttle::default();
        let p = BackoffPolicy {
            free_failures: 2,
            ..Policies::default().login_pair
        };
        let first = t.reserve_failure(Scope::LoginPair, "x", p, 100).unwrap();
        let second = t.reserve_failure(Scope::LoginPair, "x", p, 100).unwrap();
        assert_eq!(
            second.lock,
            Some(p.lock_seconds(2)),
            "the second starts the lock"
        );
        // A third, while both still run, is refused.
        assert!(t.reserve_failure(Scope::LoginPair, "x", p, 100).is_err());
        // The first was not a guess: given back, but the second's lock stays.
        t.release_failure(Scope::LoginPair, "x", first, p, 100);
        assert!(t.reserve_failure(Scope::LoginPair, "x", p, 100).is_err());
        // The second also not: back to nothing, unlocked.
        t.release_failure(Scope::LoginPair, "x", second, p, 100);
        let again = t.reserve_failure(Scope::LoginPair, "x", p, 100).unwrap();
        assert_eq!(again.lock, None);
    }

    #[test]
    fn reserved_ip_events_count_until_given_back() {
        let t = Throttle::default();
        let ip: IpAddr = "198.51.100.1".parse().unwrap();
        let limit = WindowLimit { max: 1, window: 60 };
        let r = t
            .reserve_ip(Scope::LoginIpFailures, ip, limit, 100)
            .unwrap();
        assert!(t
            .reserve_ip(Scope::LoginIpFailures, ip, limit, 100)
            .is_err());
        t.release_ip(Scope::LoginIpFailures, ip, limit, r, 100);
        t.reserve_ip(Scope::LoginIpFailures, ip, limit, 100)
            .unwrap();
    }

    #[test]
    fn backoff_doubles_and_caps() {
        let p = Policies::default().login_pair;
        assert_eq!(p.lock_seconds(4), 0);
        assert_eq!(p.lock_seconds(5), 30);
        assert_eq!(p.lock_seconds(6), 60);
        assert_eq!(p.lock_seconds(9), 480);
        assert_eq!(p.lock_seconds(10), 900);
        assert_eq!(p.lock_seconds(1000), 900);
    }

    #[test]
    fn lock_lifecycle() {
        let t = Throttle::default();
        let p = Policies::default().login_pair;
        for i in 0..4 {
            assert_eq!(t.failure(Scope::LoginPair, "x", p, 1000 + i), None);
        }
        assert_eq!(t.failure(Scope::LoginPair, "x", p, 1004), Some(30));
        assert_eq!(
            t.check_lock(Scope::LoginPair, "x", 1010),
            Err(RetryAfter(24))
        );
        assert!(t.check_lock(Scope::LoginPair, "x", 1034).is_ok());
        assert_eq!(t.failure(Scope::LoginPair, "x", p, 1040), Some(60));
        t.success(Scope::LoginPair, "x", 1041);
        assert!(t.check_lock(Scope::LoginPair, "x", 1041).is_ok());
        assert_eq!(t.failure(Scope::LoginPair, "x", p, 1042), None);
        for i in 0..3 {
            t.failure(Scope::LoginPair, "x", p, 1043 + i);
        }
        // The last failure was at 1045; a day later the counter starts over.
        assert_eq!(t.failure(Scope::LoginPair, "x", p, 1045 + 86_400), None);
    }

    #[test]
    fn bucket_refills_slowly_and_refunds() {
        let t = Throttle::default();
        let p = BucketPolicy {
            capacity: 2,
            refill_every: 100,
        };
        t.take(Scope::LoginAccountBudget, "a", p, 0).unwrap();
        t.take(Scope::LoginAccountBudget, "a", p, 10).unwrap();
        assert_eq!(
            t.take(Scope::LoginAccountBudget, "a", p, 50),
            Err(RetryAfter(50))
        );
        t.refund(Scope::LoginAccountBudget, "a", 60);
        t.take(Scope::LoginAccountBudget, "a", p, 60).unwrap();
        assert!(t.take(Scope::LoginAccountBudget, "a", p, 99).is_err());
        t.take(Scope::LoginAccountBudget, "a", p, 100).unwrap();
        // Full again after long enough: the entry is swept.
        assert!(!t.is_empty(Scope::LoginAccountBudget, 150));
        assert!(t.is_empty(Scope::LoginAccountBudget, 1000));
    }

    #[test]
    fn full_maps_evict_the_oldest_instead_of_clearing() {
        let t = Throttle::new(Policies {
            max_entries: 10,
            ..Policies::default()
        });
        let lock = BackoffPolicy {
            free_failures: 1,
            base: 1000,
            max: 1000,
            forget_after: 10_000,
        };
        // Lock "victim-0" first, then fill the map with newer keys.
        t.failure(Scope::LoginPair, "victim-0", lock, 0);
        for i in 1..30 {
            t.failure(Scope::LoginPair, &format!("k{i}"), lock, i);
        }
        assert!(t.len(Scope::LoginPair, 30) <= 10);
        // The newest entries are still locked: the map was never cleared.
        assert!(t.check_lock(Scope::LoginPair, "k29", 31).is_err());
        assert!(t.check_lock(Scope::LoginPair, "k28", 31).is_err());
        // Other scopes have their own maps.
        t.hit(Scope::SetupIpAttempts, "a", LIMIT, 31).unwrap();
        assert_eq!(t.len(Scope::SetupIpAttempts, 31), 1);
    }

    #[test]
    fn expired_entries_are_swept_periodically() {
        let t = Throttle::default();
        for i in 0..50 {
            t.hit(Scope::LoginIpAttempts, &format!("ip{i}"), LIMIT, 1000)
                .unwrap();
        }
        assert_eq!(t.len(Scope::LoginIpAttempts, 1000), 50);
        // A minute and a window later, any call sweeps them.
        assert_eq!(t.len(Scope::LoginIpAttempts, 1000 + 61), 0);
    }

    #[test]
    fn known_addresses_expire() {
        let t = Throttle::default();
        t.mark_known("a\nb", 0);
        assert!(t.is_known("a\nb", 10));
        assert!(!t.is_known("a\nc", 10));
        assert!(!t.is_known("a\nb", Policies::default().known_address_ttl));
    }
}
