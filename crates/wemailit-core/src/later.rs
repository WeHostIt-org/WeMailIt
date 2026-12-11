//! Send Later and Snooze (design/mockups/send-later-snooze.html, D1 to D33).
//!
//! ## Send Later
//!
//! A scheduled message is a **draft** in the account's Drafts folder on the
//! mail server, carrying the time in its own header [`SEND_AT_HEADER`]
//! (D4), and a row in the mail store of the app that scheduled it
//! (`scheduled_sends`, `store/later.rs`). The row names the exact copy that
//! was scheduled: its local message id, WeMailIt draft id and revision. Only
//! that copy is ever sent; a copy changed or removed elsewhere is not sent
//! and is reported (D11).
//!
//! **At most once.** A send is claimed in one conditional write of the store
//! (`waiting` to `sending`, with a random claim token) before anything is
//! asked of the mail server, so two workers, two processes on one database
//! or a restart can never both send it. The send itself goes through the
//! engine's idempotency key ([`schedule_key`]). Right before the message is
//! handed to the SMTP server the row itself records it (`handed_at`), so a
//! claim found stale after a crash ([`STALE_CLAIM_SECS`]) is returned to
//! `waiting` only when nothing may have been handed over (no `handed_at` and
//! no key record), however long the sender was gone, and is otherwise **May
//! Have Been Sent**: never tried again by itself, and sent again only when
//! the person confirms it may go out twice (D12). One send is given at most
//! [`SEND_LIMIT_SECS`], so a slow one is ended by its own sender, never
//! taken for stale while it runs.
//!
//! **Held For Your Check** ([`ScheduleState::Held`]): when the person's
//! sign-in or saved mailbox password changes, their waiting messages are
//! held until they look at them; the host also keeps a mark of those
//! credentials in each item's host scope and holds an item whose mark no
//! longer matches at its time, so a missed event still holds.
//!
//! The draft is removed only after the Sent copy is saved (the approved
//! draft removal, unchanged): a send that went out keeps the draft when the
//! Sent copy could not be saved. Keep As Draft takes the time off and keeps
//! the draft (D7). Nothing here removes a message.
//!
//! ## Snooze
//!
//! Snoozing moves the conversation's messages of one folder to the account's
//! Snoozed folder (D19) with an ordinary move, and keeps the wake time, the
//! folder they came from and the Snoozed folder they went to in the store
//! (`snoozes`, D20). The records are written (and the [`MAX_SNOOZED`] limit
//! checked) **before** anything moves, so mail that moved always has a
//! record that brings it back; a conversation none of whose messages moved
//! is then ended. Each snooze wakes from the Snoozed folder it went to, so
//! choosing another Snoozed folder later strands nothing; a Snoozed folder
//! that is gone keeps its snoozes open (and says so). A wake that could not
//! move every message back stays open and tries again. The messages get the
//! one fixed keyword [`SNOOZED_KEYWORD`] where the folder keeps keywords.
//! Waking moves them back and marks them unread (D21). Nothing is deleted.

use serde::{Deserialize, Serialize};

use crate::model::{AccountId, EmailAddress, MessageId};

/// The header that carries a scheduled draft's time (Unix seconds, UTC).
pub const SEND_AT_HEADER: &str = "X-WeMailIt-Send-At";

/// The one keyword on snoozed messages (D20). Never a tag and never listed
/// under Found In Your Mail.
pub const SNOOZED_KEYWORD: &str = "$WeMailItSnoozed";

/// The earliest a message can be scheduled: 2 minutes ahead (D14). Sooner:
/// Send Now.
pub const MIN_AHEAD_SECS: i64 = 2 * 60;

/// The latest a message can be scheduled, or mail snoozed: one year ahead
/// (D14), with a day's room for a leap year.
pub const MAX_AHEAD_SECS: i64 = 366 * 24 * 60 * 60;

/// The most messages one person may have waiting (D14), across accounts.
pub const MAX_WAITING: usize = 100;

/// The most conversations one person may have snoozed at once.
pub const MAX_SNOOZED: usize = 1000;

/// The tries after a temporary failure, counted from the time (D12): +15,
/// +30 and +60 minutes.
pub const RETRY_AFTER_SECS: [i64; 3] = [15 * 60, 30 * 60, 60 * 60];

/// The latest a message is sent (or tried) after its time: 2 hours (D12).
/// Later than that, it waits for the person to choose (Not Sent, `late`).
pub const LATEST_SECS: i64 = 2 * 60 * 60;

/// A claim older than this (well past [`SEND_LIMIT_SECS`]) belongs to a
/// sender that stopped: see the module docs.
pub const STALE_CLAIM_SECS: i64 = 15 * 60;

/// The longest one scheduled send may take, the Drafts sync included. A
/// send still running then is ended as May Have Been Sent when the message
/// may have been handed over, so its outcome is always written before its
/// claim could be thought stale ([`STALE_CLAIM_SECS`]).
pub const SEND_LIMIT_SECS: u64 = 10 * 60;

/// The host's check of the person's sending limits (D14) for one message to
/// this many recipients: `true` when it fits now. Checked with the exact
/// copy, right before it is sent.
pub type SendBudget = std::sync::Arc<dyn Fn(u32) -> bool + Send + Sync>;

#[cfg(test)]
thread_local! {
    /// A shorter [`SEND_LIMIT_SECS`] for the tests on this thread (the time
    /// limit firing before and after the hand-off).
    pub(crate) static SEND_LIMIT_FOR_TESTS: std::cell::Cell<Option<std::time::Duration>> =
        const { std::cell::Cell::new(None) };
}

/// The host's last check of an unattended send, right before the message is
/// handed to the mail server (N1): `true` when it may still go out. A
/// `false` holds it For Your Check (the person's credentials changed after
/// it was claimed); nothing is sent.
pub type HandOffCheck = std::sync::Arc<
    dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>> + Send + Sync,
>;

/// What the host's worker checks with the exact copy of an unattended send:
/// the person's sending limits, and (optionally) the last check before the
/// hand-off.
#[derive(Clone)]
pub struct SendChecks {
    /// The sending limits.
    pub budget: SendBudget,
    /// The last check before the hand-off.
    pub hand_off: Option<HandOffCheck>,
}

impl SendChecks {
    /// Only the sending limits.
    #[must_use]
    pub fn budget(budget: SendBudget) -> Self {
        Self {
            budget,
            hand_off: None,
        }
    }
}

impl std::fmt::Debug for SendChecks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SendChecks")
            .field("hand_off", &self.hand_off.is_some())
            .finish_non_exhaustive()
    }
}

/// How long a woken snooze is listed as Back From Snooze.
pub const WOKEN_SHOWN_SECS: i64 = 7 * 24 * 60 * 60;

/// The longest time zone name kept (IANA names are far shorter).
pub const MAX_ZONE_LEN: usize = 64;

/// Where a scheduled message stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleState {
    /// Waiting for its time.
    Waiting,
    /// Being edited: never sent while paused (D6).
    Paused,
    /// Claimed by a sender, being sent now.
    Sending,
    /// Sent.
    Sent,
    /// Not sent, and not tried again by itself: see [`ScheduleProblem`].
    NotSent,
    /// Taken off the schedule; an ordinary draft again (D7).
    Kept,
    /// The connection broke after the message was handed over: it may have
    /// gone out. Never tried again by itself, and sent again only when the
    /// person confirms it may go out twice.
    MaybeSent,
    /// Held For Your Check: the person's sign-in or saved mailbox password
    /// changed after it was scheduled ([`ScheduleProblem::CredentialsChanged`]).
    /// Never sent by itself; the person, signed in, sends it, changes its
    /// time (which resumes it), keeps it as a draft, or resumes them all.
    Held,
}

impl ScheduleState {
    /// Every state, in the order of the store's `CHECK` list.
    pub const ALL: [Self; 8] = [
        Self::Waiting,
        Self::Paused,
        Self::Sending,
        Self::Sent,
        Self::NotSent,
        Self::Kept,
        Self::MaybeSent,
        Self::Held,
    ];

    /// The stored word.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Paused => "paused",
            Self::Sending => "sending",
            Self::Sent => "sent",
            Self::NotSent => "not_sent",
            Self::Kept => "kept",
            Self::MaybeSent => "maybe_sent",
            Self::Held => "held",
        }
    }

    /// The state of a stored word (`None` for one never written).
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }

    /// Whether the person still has something to decide or wait for: listed
    /// in the Scheduled view.
    pub fn listed(self) -> bool {
        !matches!(self, Self::Sent | Self::Kept)
    }

    /// Counted against [`MAX_WAITING`]: every item still listed, so Not
    /// Sent and held ones count too until the person decides.
    pub fn counts(self) -> bool {
        self.listed()
    }
}

/// Why a scheduled message was not sent (or what to know about one sent).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleProblem {
    /// The mail server could not be reached, also after the tries (D12).
    Unavailable,
    /// The mail server refused the password.
    PasswordRefused,
    /// No mailbox password is saved for the account (D8).
    NoPassword,
    /// The draft was changed elsewhere since it was scheduled (D11).
    ChangedElsewhere,
    /// The draft is gone (sent or deleted elsewhere).
    DraftGone,
    /// Over the send limits at the time, or the message is too large.
    Limits,
    /// The mail server refused every recipient.
    RecipientsRefused,
    /// Some recipients were refused; it went to the others (with `sent`).
    SomeRefused,
    /// The person is blocked, the mailbox unlinked, or the mail server
    /// changed (D32): held, never sent by itself.
    Held,
    /// Sending while people are signed out is switched off by the
    /// administrator (D31).
    PausedByAdministrator,
    /// More than [`LATEST_SECS`] late (the app or server was not running, or
    /// the item was held): the person chooses (D9).
    Late,
    /// The time passed while the message was being edited (D6).
    TimePassedWhileEditing,
    /// The person's WeMailIt password was changed or reset, they signed in
    /// with a recovery code, an administrator made a password link or reset
    /// two-step for them, they used Sign Out Everywhere, or the saved
    /// mailbox password was replaced: Held For Your Check (with
    /// [`ScheduleState::Held`]).
    CredentialsChanged,
}

impl ScheduleProblem {
    /// Every problem, in the order of the store's `CHECK` list.
    pub const ALL: [Self; 13] = [
        Self::Unavailable,
        Self::PasswordRefused,
        Self::NoPassword,
        Self::ChangedElsewhere,
        Self::DraftGone,
        Self::Limits,
        Self::RecipientsRefused,
        Self::SomeRefused,
        Self::Held,
        Self::PausedByAdministrator,
        Self::Late,
        Self::TimePassedWhileEditing,
        Self::CredentialsChanged,
    ];

    /// The stored word.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::PasswordRefused => "password_refused",
            Self::NoPassword => "no_password",
            Self::ChangedElsewhere => "changed_elsewhere",
            Self::DraftGone => "draft_gone",
            Self::Limits => "limits",
            Self::RecipientsRefused => "recipients_refused",
            Self::SomeRefused => "some_refused",
            Self::Held => "held",
            Self::PausedByAdministrator => "paused_by_administrator",
            Self::Late => "late",
            Self::TimePassedWhileEditing => "time_passed_while_editing",
            Self::CredentialsChanged => "credentials_changed",
        }
    }

    /// The problem of a stored word.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

/// A scheduled message as the Scheduled view lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScheduledSend {
    /// Its id (the owner's).
    pub id: i64,
    /// The account it is sent from.
    pub account_id: AccountId,
    /// The scheduled copy in Drafts (its local id when scheduled).
    pub message: MessageId,
    /// Whether that copy is still stored here (a sync may have found it
    /// changed or gone).
    pub message_stored: bool,
    /// The draft's WeMailIt id.
    pub draft_id: String,
    /// The scheduled revision.
    pub revision: u32,
    /// When it is sent (Unix seconds, UTC).
    pub send_at: i64,
    /// The time zone it was chosen in (D3), for showing it.
    pub time_zone: String,
    /// Where it stands.
    pub state: ScheduleState,
    /// Why it was not sent, or what to know about one that was.
    pub problem: Option<ScheduleProblem>,
    /// Tries so far.
    pub attempts: u32,
    /// When it is tried next while waiting (Unix seconds).
    pub next_try_at: i64,
    /// When it went out.
    pub sent_at: Option<i64>,
    /// Recipients the mail server refused (with [`ScheduleProblem::SomeRefused`]).
    pub refused: Vec<String>,
    /// The subject, as stored for the copy (empty when not stored).
    pub subject: String,
    /// The first recipients, as stored for the copy.
    pub to: Vec<EmailAddress>,
    /// What the host kept with it (opaque to the engine; never shown).
    #[serde(skip)]
    pub host_scope: String,
}

/// What a send of a scheduled message did ([`crate::OwnerHandle::run_scheduled_send`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "outcome")]
pub enum ScheduledRun {
    /// Not due, or another sender has it: nothing was done.
    NotDue,
    /// Sent; the draft leaves Drafts once its Sent copy is saved.
    Sent {
        /// The item afterwards.
        item: ScheduledSend,
        /// How many recipients it went to (To, Cc and Bcc of the copy), for
        /// the host's sending limits.
        recipients: u32,
    },
    /// Not sent now: tried again later (`item.next_try_at`), or not at all
    /// (`item.state` is `not_sent`, `maybe_sent` or `held`).
    NotSent {
        /// The item afterwards.
        item: ScheduledSend,
    },
}

/// What the host checked before a scheduled message may go out while its
/// person is not there (D8, D31, D32). The engine sends only with
/// [`HostCheck::Allowed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostCheck {
    /// Everything holds: send.
    Allowed,
    /// Hold it with this problem; never sent by itself. Not Sent, except
    /// [`ScheduleProblem::CredentialsChanged`]: Held For Your Check.
    Hold(ScheduleProblem),
}

impl HostCheck {
    /// The state a held item is left in.
    pub fn held_state(problem: ScheduleProblem) -> ScheduleState {
        if problem == ScheduleProblem::CredentialsChanged {
            ScheduleState::Held
        } else {
            ScheduleState::NotSent
        }
    }
}

/// Where a snooze stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnoozeState {
    /// Snoozed until its time.
    Snoozed,
    /// Claimed by a waker, being woken now.
    Waking,
    /// Back in its folder.
    Woken,
    /// Ended without waking: the messages were moved out of Snoozed by hand
    /// (or are gone), or could not be found.
    Ended,
}

impl SnoozeState {
    /// Every state, in the order of the store's `CHECK` list.
    pub const ALL: [Self; 4] = [Self::Snoozed, Self::Waking, Self::Woken, Self::Ended];

    /// The stored word.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Snoozed => "snoozed",
            Self::Waking => "waking",
            Self::Woken => "woken",
            Self::Ended => "ended",
        }
    }

    /// The state of a stored word.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

/// Why a snooze woke.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeReason {
    /// Its time came.
    Time,
    /// Wake Now (D29).
    ByHand,
    /// A new reply from someone else arrived (D25).
    NewReply,
}

impl WakeReason {
    /// The stored word.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Time => "time",
            Self::ByHand => "by_hand",
            Self::NewReply => "new_reply",
        }
    }

    /// The reason of a stored word.
    pub fn parse(s: &str) -> Option<Self> {
        [Self::Time, Self::ByHand, Self::NewReply]
            .into_iter()
            .find(|v| v.as_str() == s)
    }
}

/// A snoozed conversation (of one folder) as the Snoozed view lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnoozedItem {
    /// Its id (the owner's).
    pub id: i64,
    /// The account.
    pub account_id: AccountId,
    /// When it comes back (Unix seconds, UTC).
    pub wake_at: i64,
    /// The time zone it was chosen in, for showing it.
    pub time_zone: String,
    /// Where it stands.
    pub state: SnoozeState,
    /// The folder it came from and goes back to (its name).
    pub origin_name: String,
    /// Why it woke (with [`SnoozeState::Woken`]).
    pub woke_because: Option<WakeReason>,
    /// When it woke.
    pub woke_at: Option<i64>,
    /// The folder it went back to, when it is stored here.
    pub back_in: Option<crate::model::FolderId>,
    /// The messages, where they are stored now (in Snoozed while snoozed, in
    /// the folder they went back to once woken).
    pub messages: Vec<MessageId>,
    /// Their conversation where they are now, when stored.
    pub conversation: Option<crate::model::ConversationId>,
    /// The subject of its newest message, when stored.
    pub subject: String,
    /// The sender of its newest message, when stored.
    pub from: Option<EmailAddress>,
    /// How many messages it holds.
    pub count: u32,
    /// The Snoozed folder it waits in is not there any more (renamed or
    /// removed on the mail server): it stays snoozed, and is woken once the
    /// folder is back (or its mail is moved by hand).
    pub folder_missing: bool,
}

/// What [`crate::OwnerHandle::snooze_messages`] did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnoozeReport {
    /// The snoozes made (one per conversation of the selection).
    pub snoozed: Vec<SnoozedItem>,
    /// Messages that could not be moved (left where they were).
    pub failed: Vec<MessageId>,
}

/// What a wake did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WakeReport {
    /// The item afterwards.
    pub item: SnoozedItem,
    /// The folder it went back to was gone: it went to the Inbox (D23).
    pub to_inbox_instead: bool,
}

/// What to do about a missing Snoozed folder (asked once per account, D19).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnoozedFolderChoice {
    /// Make a folder "Snoozed" on the mail server.
    Create,
    /// Use this folder of the account.
    Choose(crate::model::FolderId),
}

/// The name of a Snoozed folder made on request.
pub const SNOOZED_FOLDER_NAME: &str = "Snoozed";

/// The field of the refusal "this account has no Snoozed folder yet".
pub const SNOOZED_FOLDER_FIELD: &str = "snoozed_folder";

/// The field of a time out of range ([`check_time`]).
pub const TIME_FIELD: &str = "time";

/// The field of a refusal for a folder Snooze is not offered in (D23).
pub const SNOOZE_FOLDER_FIELD: &str = "folder";

/// The engine's idempotency key of a scheduled message's send: one per item
/// and scheduled revision, so a repeat never sends again.
pub fn schedule_key(id: i64, draft_id: &str, revision: u32) -> String {
    format!("later:{id}:{draft_id}:{revision}")
}

/// Why a time is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeProblem {
    /// Less than [`MIN_AHEAD_SECS`] ahead (or past).
    TooSoon,
    /// More than [`MAX_AHEAD_SECS`] ahead.
    TooLate,
}

impl TimeProblem {
    /// The words for the person.
    pub fn message(self) -> &'static str {
        match self {
            Self::TooSoon => "Choose a time at least 2 minutes from now, or send it now.",
            Self::TooLate => "Choose a time within a year from now.",
        }
    }
}

/// Checks a scheduled time `at` (Unix seconds) against `now` (D14).
///
/// # Errors
///
/// Why it is not allowed.
pub fn check_time(at: i64, now: i64) -> Result<(), TimeProblem> {
    if at < now.saturating_add(MIN_AHEAD_SECS) {
        Err(TimeProblem::TooSoon)
    } else if at > now.saturating_add(MAX_AHEAD_SECS) {
        Err(TimeProblem::TooLate)
    } else {
        Ok(())
    }
}

/// Checks a wake time `at`: in the future (any amount; a minute is fine for
/// Snooze) and at most a year ahead.
///
/// # Errors
///
/// Why it is not allowed.
pub fn check_wake_time(at: i64, now: i64) -> Result<(), TimeProblem> {
    if at <= now {
        Err(TimeProblem::TooSoon)
    } else if at > now.saturating_add(MAX_AHEAD_SECS) {
        Err(TimeProblem::TooLate)
    } else {
        Ok(())
    }
}

/// A time zone name as kept: an IANA-looking name of letters, digits, `/`,
/// `_`, `-` and `+`, at most [`MAX_ZONE_LEN`] long; anything else is `UTC`.
/// Only shown, never used to compute the time (the instant is stored).
pub fn clean_zone(zone: &str) -> String {
    let zone = zone.trim();
    let ok = !zone.is_empty()
        && zone.len() <= MAX_ZONE_LEN
        && zone
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+'));
    if ok {
        zone.to_owned()
    } else {
        "UTC".to_owned()
    }
}

/// When a waiting message that failed for a temporary reason after
/// `attempts` tries (counting the one that failed) is tried next, or `None`
/// when it is not tried again: after the last of [`RETRY_AFTER_SECS`], or
/// when that try would be more than [`LATEST_SECS`] late (D12).
pub fn next_try(send_at: i64, attempts: u32, now: i64) -> Option<i64> {
    let index = usize::try_from(attempts).ok()?.checked_sub(1)?;
    let after = *RETRY_AFTER_SECS.get(index)?;
    let at = send_at.saturating_add(after).max(now.saturating_add(60));
    (at <= send_at.saturating_add(LATEST_SECS)).then_some(at)
}

/// Whether a due message is too late to go out by itself at `now` (D9, D12).
pub fn too_late(send_at: i64, now: i64) -> bool {
    now > send_at.saturating_add(LATEST_SECS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_checked_against_the_limits() {
        let now = 1_000_000;
        assert_eq!(check_time(now, now), Err(TimeProblem::TooSoon));
        assert_eq!(check_time(now + 119, now), Err(TimeProblem::TooSoon));
        assert_eq!(check_time(now + 120, now), Ok(()));
        assert_eq!(check_time(now + MAX_AHEAD_SECS, now), Ok(()));
        assert_eq!(
            check_time(now + MAX_AHEAD_SECS + 1, now),
            Err(TimeProblem::TooLate)
        );
        assert_eq!(check_wake_time(now + 1, now), Ok(()));
        assert_eq!(check_wake_time(now, now), Err(TimeProblem::TooSoon));
    }

    #[test]
    fn retries_come_at_15_30_and_60_minutes_and_stop_two_hours_late() {
        let at = 10_000;
        assert_eq!(next_try(at, 1, at), Some(at + 15 * 60));
        assert_eq!(next_try(at, 2, at + 15 * 60), Some(at + 30 * 60));
        assert_eq!(next_try(at, 3, at + 30 * 60), Some(at + 60 * 60));
        assert_eq!(next_try(at, 4, at + 60 * 60), None);
        assert_eq!(next_try(at, 0, at), None);
        // A first try that was itself late: the next one is never in the past,
        // and never later than two hours after the time.
        assert_eq!(next_try(at, 1, at + 20 * 60), Some(at + 20 * 60 + 60));
        assert_eq!(next_try(at, 3, at + LATEST_SECS), None);
        assert!(!too_late(at, at + LATEST_SECS));
        assert!(too_late(at, at + LATEST_SECS + 1));
    }

    #[test]
    fn states_and_problems_round_trip() {
        for s in ScheduleState::ALL {
            assert_eq!(ScheduleState::parse(s.as_str()), Some(s));
        }
        for p in ScheduleProblem::ALL {
            assert_eq!(ScheduleProblem::parse(p.as_str()), Some(p));
        }
        for s in SnoozeState::ALL {
            assert_eq!(SnoozeState::parse(s.as_str()), Some(s));
        }
        assert_eq!(ScheduleState::parse("cancelled"), None);
    }

    #[test]
    fn zones_are_kept_only_when_they_look_like_names() {
        assert_eq!(clean_zone("Europe/Amsterdam"), "Europe/Amsterdam");
        assert_eq!(
            clean_zone("America/Port-au-Prince"),
            "America/Port-au-Prince"
        );
        assert_eq!(clean_zone("Etc/GMT+5"), "Etc/GMT+5");
        assert_eq!(clean_zone(""), "UTC");
        assert_eq!(clean_zone("Europe/Amsterdam\r\nX: y"), "UTC");
        assert_eq!(clean_zone(&"A".repeat(65)), "UTC");
    }

    #[test]
    fn the_key_names_the_item_and_its_revision() {
        assert_eq!(
            schedule_key(7, "0123456789abcdef0123456789abcdef", 3),
            "later:7:0123456789abcdef0123456789abcdef:3"
        );
        // The engine's key rules: 1 to 128 of letters, digits, `.`, `_`, `:`, `-`.
        let key = schedule_key(i64::MAX, "0123456789abcdef0123456789abcdef", u32::MAX);
        assert!(key.len() <= 128);
        assert!(crate::IdempotencyKey::new(key).is_ok());
    }
}
