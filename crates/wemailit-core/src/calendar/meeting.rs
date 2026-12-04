//! Meetings (Calendar round three): what the engine answers about an
//! invitation in a mail and about answering one ([`super::itip`] reads and
//! writes the text).

use serde::Serialize;

use super::itip::Method;
use super::{PartStat, RepliesBy};
use crate::model::{AccountId, CalendarEventId, DavCollectionId, MessageId};

/// Which of the invitation card's cases a mail is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InvitationKind {
    /// An invitation not in the account's calendars ("From Outside").
    New,
    /// An invitation already in a calendar, as new as this one ("From A
    /// Colleague").
    Current,
    /// A newer version of an event in a calendar ("Updated").
    Update,
    /// A cancellation ("Cancelled").
    Cancel,
    /// An answer to the account's invitation ("An Answer To Yours").
    Reply,
}

impl InvitationKind {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Current => "current",
            Self::Update => "update",
            Self::Cancel => "cancel",
            Self::Reply => "reply",
        }
    }
}

/// The event an invitation is about, in the account's calendar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InvitationEvent {
    /// Its id.
    pub event: CalendarEventId,
    /// Its calendar.
    pub calendar: DavCollectionId,
    /// The calendar's name (server text).
    pub calendar_name: String,
    /// The version to act against.
    pub revision: Option<String>,
    /// Cancelled already.
    pub cancelled: bool,
    /// Its calendar is read-only.
    pub read_only: bool,
}

/// What the event in the calendar was before an update (the invitation
/// has the new values).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InvitationChanges {
    /// The title before.
    pub summary: String,
    /// The place before.
    pub location: String,
    /// The start before (Unix seconds).
    pub start: i64,
    /// The end before.
    pub end: i64,
    /// All day before.
    pub all_day: bool,
    /// All day: the first day before.
    pub start_date: Option<String>,
    /// All day: the day after the last before.
    pub end_date: Option<String>,
    /// The time changed (the earlier answer no longer holds).
    pub time_changed: bool,
}

/// An event of the person's day overlapping an invitation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Conflict {
    /// The event.
    pub event: CalendarEventId,
    /// Its title (cleaned text).
    pub summary: String,
    /// Its start.
    pub start: i64,
    /// Its end.
    pub end: i64,
    /// All day.
    pub all_day: bool,
    /// All day: the first day (`YYYY-MM-DD`, to show instead of `start`).
    pub start_date: Option<String>,
    /// All day: the day after the last.
    pub end_date: Option<String>,
}

/// How the people invited to the account's meeting answered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Tally {
    /// Accepted.
    pub accepted: u32,
    /// Tentative.
    pub tentative: u32,
    /// Declined.
    pub declined: u32,
    /// Not answered yet.
    pub waiting: u32,
}

/// An answer to the account's invitation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReplyFacts {
    /// Who answered (their `CN`, cleaned).
    pub name: Option<String>,
    /// Their address.
    pub address: String,
    /// Their answer.
    pub answer: PartStat,
    /// The account's calendar shows this answer already.
    pub recorded: bool,
    /// Everyone's answers, from the account's calendar.
    pub tally: Tally,
}

/// What the person can do with an invitation now.
#[allow(clippy::struct_excessive_bools)] // one flag per button
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct InvitationActions {
    /// Accept / Tentative / Decline.
    pub answer: bool,
    /// Update My Calendar.
    pub update: bool,
    /// Remove From Calendar. About one day of a series (`occurrence`):
    /// Remove This Day From My Calendar.
    pub remove: bool,
    /// Add To My Calendar Only: a new invitation that does not name the
    /// account's address is added as the person's own event, without
    /// people, and nothing is sent (Meetings D3).
    pub add_only: bool,
}

/// The invitation card of a mail.
#[allow(clippy::struct_excessive_bools)] // one flag per fact
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InvitationCard {
    /// The mail.
    pub message: MessageId,
    /// The account it arrived in.
    pub account: AccountId,
    /// What it asks.
    pub method: Method,
    /// The case.
    pub kind: InvitationKind,
    /// The mail is in Junk: details only.
    pub junk: bool,
    /// Title (cleaned text).
    pub summary: String,
    /// Place (cleaned text).
    pub location: String,
    /// Start (Unix seconds).
    pub start: i64,
    /// End.
    pub end: i64,
    /// All day.
    pub all_day: bool,
    /// All day: the first day.
    pub start_date: Option<String>,
    /// All day: the day after the last.
    pub end_date: Option<String>,
    /// The organizer's zone, when it was made in one.
    pub time_zone: Option<String>,
    /// A series.
    pub repeats: bool,
    /// About one day of a series only.
    pub occurrence: bool,
    /// The organizer's name.
    pub organizer_name: Option<String>,
    /// The organizer's address.
    pub organizer_address: Option<String>,
    /// The mail's sender (its one `From` address).
    pub sender_address: Option<String>,
    /// The mail has exactly one `From` address and it is the organizer (a
    /// reply: the person answering).
    pub sender_matches: bool,
    /// The person's own mail server verified the sender's domain
    /// ([`crate::calendar::sender`]: the topmost `Authentication-Results`
    /// of that server says DMARC, or an aligned DKIM, passed). Update and
    /// Remove need `confirm_unverified` when it did not.
    pub sender_verified: bool,
    /// The invitation is older than the event in the calendar (kind
    /// `Current`): changed since, nothing is offered; `changes` holds the
    /// calendar's newer values.
    pub outdated: bool,
    /// The card's times are known (a reply or a cancellation may leave them
    /// out, and no copy gives them): else `start` and `end` are 0.
    pub times_known: bool,
    /// How many people are invited.
    pub attendee_count: u32,
    /// The account's address is not among the people invited (the mail
    /// came through a list or another address): answering is only as this
    /// address, the account's own, and only when the person chose so
    /// explicitly ([`InvitationAnswer::answer_as_self`], Meetings D3).
    /// WeMailIt knows no aliases of an account, so no other address is ever
    /// offered (Meetings D4).
    pub you_answer_as: Option<String>,
    /// Not addressed to the account: the list it most likely came through
    /// (an address of the mail's `To` or `Cc` that is among the people
    /// invited, else a group among them). Shown only; never answered as
    /// (Meetings D4).
    pub via: Option<String>,
    /// The account's address is among the people invited.
    pub addressed_to_you: bool,
    /// The account's answer.
    pub your_answer: Option<PartStat>,
    /// The event in the account's calendar.
    pub event: Option<InvitationEvent>,
    /// An update: the values before (the copy's); outdated: the copy's
    /// newer values.
    pub changes: Option<InvitationChanges>,
    /// Events of the person's day at the same time (at most 3).
    pub conflicts: Vec<Conflict>,
    /// A reply: who answered what.
    pub reply: Option<ReplyFacts>,
    /// A new invitation: the calendars it can be added to (writable, of the
    /// account it arrived in).
    pub calendars: Vec<(DavCollectionId, String)>,
    /// Who sends the answer.
    pub replies_by: Option<RepliesBy>,
    /// What can be done now.
    pub actions: InvitationActions,
    /// Why nothing (or less) can be done.
    pub reason: Option<String>,
}

/// An answer to an invitation in a mail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationAnswer {
    /// Accepted, tentative or declined.
    pub answer: PartStat,
    /// Tell the organizer.
    pub send_reply: bool,
    /// A comment (only when WeMailIt sends the answer).
    pub comment: String,
    /// A new invitation accepted: the calendar to add it to.
    pub calendar: Option<DavCollectionId>,
    /// The version of the event in the calendar answered.
    pub revision: Option<String>,
    /// The person chose Answer As their own address for an invitation that
    /// does not name it (`you_answer_as`): required then, refused without.
    pub answer_as_self: bool,
}

/// What became of the answer to the organizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplyStatus {
    /// WeMailIt sent it (a mail through the normal send path).
    Sent,
    /// Nothing was sent (the person chose not to, or nothing was done).
    NotSent,
    /// WeMailIt tried to send it and could not (the reason is given); the
    /// calendar was still written.
    Failed,
    /// The calendar server sends it (RFC 6638).
    ByServer,
}

impl ReplyStatus {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::NotSent => "not_sent",
            Self::Failed => "failed",
            Self::ByServer => "by_server",
        }
    }

    /// An answer goes (or went) to the organizer.
    pub fn reaches_organizer(self) -> bool {
        matches!(self, Self::Sent | Self::ByServer)
    }
}

/// How an invitation action ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InvitationOutcome {
    /// The calendar was written.
    Saved,
    /// Only the answer was sent (a new invitation declined): nothing added.
    Sent,
    /// A new invitation declined without a reply: nothing was added and
    /// nothing was sent.
    NotAdded,
    /// Changed since it was read: nothing done.
    Changed,
    /// Gone from the server.
    Gone,
    /// Removed (a copy kept under Recently Deleted).
    Deleted,
    /// No answer: it may have happened (the copy is kept).
    Unavailable,
    /// No copy could be kept, so nothing was removed.
    CopyNotKept,
}

impl InvitationOutcome {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Saved => "saved",
            Self::Sent => "sent",
            Self::NotAdded => "not_added",
            Self::Changed => "changed",
            Self::Gone => "gone",
            Self::Deleted => "deleted",
            Self::Unavailable => "unavailable",
            Self::CopyNotKept => "copy_not_kept",
        }
    }
}

/// An invitation action's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationAction {
    /// How it ended.
    pub outcome: InvitationOutcome,
    /// What became of the answer to the organizer.
    pub reply: ReplyStatus,
    /// Why sending the answer failed (`reply` `Failed`).
    pub reply_error: Option<String>,
    /// Something was added to the calendar (a new invitation accepted).
    pub added: bool,
    /// The event in the calendar now.
    pub event: Option<CalendarEventId>,
    /// The copy under Recently Deleted (removed).
    pub deleted: Option<i64>,
    /// The card as it reads now.
    pub card: Option<Box<InvitationCard>>,
}

/// How answering an event in the calendar ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AnswerOutcome {
    /// Written.
    Saved,
    /// Changed since it was read: nothing written or sent.
    Changed,
    /// Gone from the server.
    Gone,
}

impl AnswerOutcome {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Saved => "saved",
            Self::Changed => "changed",
            Self::Gone => "gone",
        }
    }
}

/// Answering an event in the calendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventAnswer {
    /// How it ended.
    pub outcome: AnswerOutcome,
    /// What became of the answer to the organizer.
    pub reply: ReplyStatus,
    /// Why sending the answer failed (`reply` `Failed`).
    pub reply_error: Option<String>,
    /// The event.
    pub event: Option<CalendarEventId>,
}

/// The sending limits a write that has people told is checked and counted
/// against (the server's and the desktop's own throttles): `check` before
/// the write, with the number of people told; `count` after a write that
/// was made. The engine calls both with the same number, the one it works
/// out from the event it writes.
pub trait SendBudget: Send + Sync {
    /// Whether `people` more fit.
    fn check(&self, people: u32) -> bool;
    /// Counts `people`.
    fn count(&self, people: u32);
}

/// The sending limits of one request ([`SendBudget`]), or none (tests,
/// tools).
#[derive(Clone, Default)]
pub struct SendGate(Option<std::sync::Arc<dyn SendBudget>>);

impl std::fmt::Debug for SendGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "SendGate(limited)"
        } else {
            "SendGate(unlimited)"
        })
    }
}

impl SendGate {
    /// No limits.
    pub fn unlimited() -> Self {
        Self(None)
    }

    /// Limited by `budget`.
    pub fn new(budget: std::sync::Arc<dyn SendBudget>) -> Self {
        Self(Some(budget))
    }

    /// Whether `people` more fit (always, for none told).
    pub fn check(&self, people: u32) -> bool {
        people == 0 || self.0.as_ref().is_none_or(|b| b.check(people))
    }

    /// Counts `people` (nothing, for none told).
    pub fn count(&self, people: u32) {
        if people > 0 {
            if let Some(b) = &self.0 {
                b.count(people);
            }
        }
    }
}

/// The error of a write whose people told do not fit the sending limits
/// (the caller answers its own limit error instead, when it has one).
pub(crate) fn over_sending_limits() -> crate::error::Error {
    crate::error::Error::TooMany(
        "This would tell more people than your sending limits allow right now. Nothing was \
         changed"
            .into(),
    )
}

/// The `PARTSTAT` of an answer (`None`: not one a person gives).
pub fn partstat_text(answer: PartStat) -> Option<&'static str> {
    match answer {
        PartStat::Accepted => Some("ACCEPTED"),
        PartStat::Tentative => Some("TENTATIVE"),
        PartStat::Declined => Some("DECLINED"),
        PartStat::NeedsAction | PartStat::Delegated => None,
    }
}

/// The answer a person gives, by its wire name (`accepted`, `tentative`,
/// `declined`); anything else is `None` (the routes answer 422 with a
/// problem on `answer`, as the engine does for `needs_action`).
pub fn answer_named(name: &str) -> Option<PartStat> {
    match name {
        "accepted" => Some(PartStat::Accepted),
        "tentative" => Some(PartStat::Tentative),
        "declined" => Some(PartStat::Declined),
        _ => None,
    }
}

/// The error of an answer that is not one a person gives.
pub fn answer_problem() -> crate::error::Error {
    crate::error::Error::invalid_config("answer", "must be accepted, tentative or declined")
}

/// An answer read (`ACCEPTED` …).
pub fn partstat_of(text: &str) -> PartStat {
    match text.trim().to_ascii_uppercase().as_str() {
        "ACCEPTED" => PartStat::Accepted,
        "TENTATIVE" => PartStat::Tentative,
        "DECLINED" => PartStat::Declined,
        "DELEGATED" => PartStat::Delegated,
        _ => PartStat::NeedsAction,
    }
}
