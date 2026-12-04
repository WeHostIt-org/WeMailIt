//! Meetings of an owner's scope (Calendar round three): invitations in
//! mail, answering them and the account's invited events, updates and
//! cancellations ([`crate::calendar::itip`], [`crate::calendar::meeting`]).
//!
//! Invitations are hostile input:
//!
//! - **Nothing happens by itself.** Reading a mail's invitation reads only
//!   (it may store the account's own copy of the event when it is found on
//!   the server and not yet here); nothing is added, changed or sent until
//!   the person acts.
//! - **Who it is really from.** The mail must name exactly one sender
//!   (`From`), and it must be the invitation's `ORGANIZER` (the answering
//!   attendee, for a reply), and every changed day must name the same
//!   organizer; else nothing can be done and the card says so. Whether the
//!   sender is verified ([`crate::calendar::sender`]) is shown, and Update
//!   and Remove need `confirm_unverified` when it is not.
//! - **Only the account's own copy.** The copy of the event is looked for in
//!   the account the mail arrived in and in its own calendars only (never a
//!   calendar shared with it, never another account), hidden ones included,
//!   with the same pick every time; when none is stored here the calendar
//!   server is asked for that `UID` (bounded, with a deadline) before the
//!   invitation is called new. A lookup that fails is an error.
//! - **Only the same event, only as iTIP allows.** An update acts only when
//!   newer (`SEQUENCE`, then `DTSTAMP`, RFC 5546 2.1.5); an older invitation
//!   is "outdated" and offers nothing; a cancellation applies only when not
//!   older than the copy; an invitation for an event the person removed
//!   (under Recently Deleted) is not new again unless it is newer.
//! - **Answers go to the organizer in the item**, on the person's action,
//!   through the normal send path (its checks and limits). WeMailIt sends an
//!   answer only where the calendar server does not (`SCHEDULE-AGENT=CLIENT`
//!   on the organizer marks those events), never both. Every answer
//!   WeMailIt sends is checked and counted against the sending limits
//!   ([`SendGate`]); one the server sends is not.
//! - **No permanent deletes.** Removing a cancelled event keeps a copy under
//!   Recently Deleted.
//! - **Ids first**, as every calendar change: the mail (and a calendar named
//!   in the answer) is looked up within the owner before anything else.
//! - Reading the mail's parts and every item runs on the blocking pool under
//!   `catch_unwind` ([`blocking`]).

use std::time::Duration;

use super::calendar::viewer_zone;
use super::calendar_write::{blocking, member_href, refused, Put, WholeDelete};
use super::contacts::unix_now;
use super::{Loaded, Scope};
use crate::calendar::edit::{self, NotEditable};
use crate::calendar::event::{index_rows, shown_zone, Indexed};
use crate::calendar::itip::{self, Invitation, Method};
use crate::calendar::meeting::{
    answer_problem, over_sending_limits, partstat_of, partstat_text, AnswerOutcome, Conflict,
    EventAnswer, InvitationAction, InvitationActions, InvitationAnswer, InvitationCard,
    InvitationChanges, InvitationEvent, InvitationKind, InvitationOutcome, ReplyFacts, ReplyStatus,
    SendGate, Tally,
};
use crate::calendar::write::{EventDelete, MAX_EVENT_ITEM_BYTES};
use crate::calendar::{EventQuery, PartStat, RepliesBy, MAX_RANGE_SECONDS};
use crate::compose::{CalendarPart, Draft};
use crate::dav::client::{Condition, DavSession};
use crate::dav::path_key;
use crate::dav::sync::Fetched;
use crate::error::{Error, Result};
use crate::model::{AccountId, CalendarEventId, DavCollectionId, EmailAddress, MessageId};
use crate::store::{WritableCalendar, WritableEvent};

/// Most events with the same key looked at for one invitation.
const MAX_COPIES: usize = 8;
/// Most conflicts shown.
const MAX_CONFLICTS: usize = 3;
/// Most of the account's own calendars asked for an invitation's `UID`.
const MAX_LOOKUP_CALENDARS: usize = 8;
/// Most items one calendar answers for a `UID`.
const MAX_LOOKUP_ITEMS: usize = 4;
/// How long asking the server for an invitation's `UID` may take.
const LOOKUP_DEADLINE: Duration = Duration::from_secs(10);
/// Most items under Recently Deleted looked at for one invitation.
const MAX_DELETED_LOOKED_AT: usize = 4;

/// The bytes of a `UID` looked for in removed copies: `UID:` and these fit
/// a line of 75 octets, so folding never splits them (recheck N9).
const UID_NEEDLE_BYTES: usize = 70;

/// The account's copy of an invitation's event.
struct Found {
    /// The stored event (`None`: found on the server in a hidden calendar).
    event: Option<WritableEvent>,
    /// The item and the event's key in it.
    raw: Vec<u8>,
    key: String,
    /// The hidden calendar's name it is in.
    hidden_in: Option<String>,
}

/// An invitation with what the account has of it.
struct Context {
    card: InvitationCard,
    invite: Invitation,
    copy: Option<WritableEvent>,
    own: String,
    /// About one day of a series held in the calendar (`copy` is the
    /// series): that day.
    day: Option<Day>,
}

/// The answers of everyone but the organizer, from an index reading.
fn tally_of(ev: &Indexed) -> Tally {
    let mut t = Tally::default();
    for code in ev.answer_codes() {
        match code {
            'a' => t.accepted += 1,
            't' => t.tentative += 1,
            'd' => t.declined += 1,
            _ => t.waiting += 1,
        }
    }
    t
}

fn answer_code(answer: PartStat) -> char {
    match answer {
        PartStat::Accepted => 'a',
        PartStat::Tentative => 't',
        PartStat::Declined => 'd',
        PartStat::NeedsAction => 'n',
        PartStat::Delegated => 'o',
    }
}

fn not_actionable(why: &str) -> Error {
    Error::Refused(format!("{why}. Nothing was changed"))
}

/// The start of every [`added_uid`]: an invitation whose own `UID` starts so
/// is never acted on (recheck N6: it could pose as a person's own copy).
pub(crate) const ADDED_UID_PREFIX: &str = "wemailit-added-";

/// The `UID` of the person's own copy of the invitation `uid` from
/// `organizer`, added by the account with address `own` without answering
/// (Add To My Calendar Only): never the organizer's (review L1), the same
/// for every Add of that invitation (so the card finds it, and a second Add
/// meets the first), also after the account is added again or on another
/// WeMailIt (recheck N6: the address, not the row id). Another organizer's
/// invitation with the same `UID` gets another one. Not keyed: the engine
/// has no per-installation secret at hand to key it with, and it need not
/// be secret (an invitation using such a `UID` is refused, and only an
/// event without an organizer counts as the copy).
pub(crate) fn added_uid(own: &str, organizer: &str, uid: &str) -> String {
    use std::fmt::Write as _;
    let text = format!(
        "wemailit-added\0{}\0{}\0{}",
        own.trim().to_lowercase(),
        organizer.trim().to_lowercase(),
        uid.trim()
    );
    let digest = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
    let mut out = String::from(ADDED_UID_PREFIX);
    for b in digest.as_ref().iter().take(16) {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// One Add To My Calendar Only of an invitation running (review L3): held
/// while it runs, given back when dropped.
struct AddTurn<'a> {
    set:
        &'a std::sync::Mutex<std::collections::HashSet<(crate::owner::OwnerId, AccountId, String)>>,
    key: (crate::owner::OwnerId, AccountId, String),
}

impl<'a> AddTurn<'a> {
    /// The turn for `key`, unless another Add of it runs now.
    fn take(
        set: &'a std::sync::Mutex<
            std::collections::HashSet<(crate::owner::OwnerId, AccountId, String)>,
        >,
        key: (crate::owner::OwnerId, AccountId, String),
    ) -> Option<Self> {
        let fresh = set
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.clone());
        fresh.then_some(Self { set, key })
    }
}

impl Drop for AddTurn<'_> {
    fn drop(&mut self) {
        self.set
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.key);
    }
}

/// The index reading of the event with key `key` of item `raw`.
fn index_of(raw: &[u8], key: &str) -> Option<Indexed> {
    index_rows(raw).ok().and_then(|rows| {
        rows.iter()
            .find(|r| r.key == key)
            .and_then(|row| serde_json::from_str(&row.data).ok())
    })
}

/// One day of a series held in the account's calendar, that an invitation
/// or a cancellation is about (Meetings D2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Day {
    /// The day's frame time in the series.
    frame: i64,
    /// The day is one of the series': changed on its own already, or one
    /// its rule makes and not left out. Else (or when it cannot be read)
    /// nothing is done for it.
    in_series: bool,
}

/// What the account's copy `raw` of a series (key `key`) has of the day
/// the invitation `part` is about (its event with key `day_key`): that
/// day's facts for `own` (the series' organizer and who answers for it;
/// the day's own answer), its version (its changed copy's, else the
/// series'), its index reading as it is in the calendar (`now` for a day
/// not changed on its own), and the day. Run with [`blocking`].
type DayRead = (
    Option<edit::Meeting>,
    Option<(i64, Option<i64>)>,
    Option<Indexed>,
    Option<Day>,
);

fn read_day(raw: &[u8], key: &str, part: &[u8], day_key: &str, own: &str, now: i64) -> DayRead {
    let Some(frame) = edit::day_in_series(raw, key, part, day_key) else {
        let day = Day {
            frame: 0,
            in_series: false,
        };
        return (edit::meeting_of(raw, key, own), None, None, Some(day));
    };
    if let Some(over) = edit::override_at(raw, key, frame) {
        return (
            edit::meeting_of(raw, &over, own),
            itip::version_of(raw, &over),
            index_of(raw, &over),
            Some(Day {
                frame,
                in_series: true,
            }),
        );
    }
    let data = index_rows(raw)
        .ok()
        .and_then(|rows| rows.into_iter().find(|r| r.key == key).map(|r| r.data));
    let in_series = data.is_some_and(|d| super::calendar_write::open_occurrence(&d, frame));
    let index = if in_series {
        edit::with_override(raw, key, frame, now)
            .ok()
            .and_then(|(r, k)| index_of(&r, &k))
    } else {
        None
    };
    (
        edit::meeting_of(raw, key, own),
        itip::version_of(raw, key),
        index,
        Some(Day { frame, in_series }),
    )
}

/// Midnight starting day `date` (`YYYY-MM-DD`) in `tz`, Unix seconds.
fn local_midnight(date: &str, tz: &jiff::tz::TimeZone) -> Option<i64> {
    let d: jiff::civil::Date = date.parse().ok()?;
    Some(d.to_zoned(tz.clone()).ok()?.timestamp().as_second())
}

/// The values of a copy, for the card's "before" (an update) or "now in
/// your calendar" (an outdated invitation).
fn changes_of(copy: &Indexed, invite: Option<&Indexed>) -> InvitationChanges {
    let (start, end, all_day, start_date, end_date) = itip::times_of(copy);
    InvitationChanges {
        summary: copy.summary.clone(),
        location: copy.location.clone(),
        start,
        end,
        all_day,
        start_date,
        end_date,
        time_changed: invite.is_some_and(|i| itip::times_differ(copy, i)),
    }
}

impl Scope {
    /// The message `id` (of the owner, on an account the scope sees), its
    /// first invitation, and what the account has of it; conflicts are
    /// placed in `zone` (else the calendar settings' zone, else UTC).
    #[allow(clippy::too_many_lines)] // one case after another, kept together
    async fn invitation_context(
        &self,
        id: MessageId,
        zone: Option<String>,
    ) -> Result<Option<Context>> {
        let msg = self.message(id).await?;
        let raw = match self.load_message(id).await? {
            Loaded::Cached(raw) | Loaded::Downloaded(raw, _) => raw,
        };
        let account = msg.account_id;
        let config = self
            .accounts()
            .await?
            .into_iter()
            .find(|a| a.id == account)
            .map(|a| a.config)
            .ok_or(Error::NotFound {
                what: "account",
                id: account.0,
            })?;
        let own = config.email.trim().to_lowercase();
        let hosts = vec![config.imap.host.clone(), config.smtp.host.clone()];
        let from: Vec<String> = msg
            .from
            .iter()
            .map(|a| a.address.trim().to_lowercase())
            .filter(|a| !a.is_empty())
            .collect();
        let one_from = from.len() == 1;
        let sender = from.first().cloned();
        let sender_domain = sender
            .as_deref()
            .and_then(|s| s.rsplit_once('@'))
            .map_or_else(String::new, |(_, d)| d.to_owned());
        let now = unix_now();
        let Some((invite, part, sender_verified, range)) = blocking(move || {
            let parts = itip::calendar_parts(&raw);
            let (invite, part) = parts
                .into_iter()
                .find_map(|p| itip::read(&p, now).map(|i| (i, p)))?;
            let verified = crate::calendar::sender::sender_verified(&raw, &sender_domain, &hosts);
            let range = invite.occurrence && edit::day_has_range(&part, &invite.key);
            Some((invite, part, verified, range))
        })
        .await?
        else {
            return Ok(None);
        };
        let junk = self.is_junk(msg.folder_id).await?;
        let organizer = invite.organizer.clone();
        let sender_matches = one_from
            && match invite.method {
                Method::Reply => invite
                    .attendees
                    .first()
                    .is_some_and(|a| Some(&a.address) == sender.as_ref()),
                Method::Request | Method::Cancel => organizer
                    .as_ref()
                    .is_some_and(|o| Some(&o.address) == sender.as_ref()),
            };
        // One day of a series (Meetings D2): the account's copy of the
        // series, acted on for that day only.
        let series = if invite.occurrence {
            let key = crate::calendar::event::event_key(Some(&invite.uid), None);
            self.copy_of(&invite.uid, &key, account).await?
        } else {
            None
        };
        let series_held = series.is_some();
        // The account's copy: the series for one day of it, else the same
        // key (the series, or the one day), in the account's own calendars.
        let found = match series {
            Some(s) => Some(s),
            None => self.copy_of(&invite.uid, &invite.key, account).await?,
        };
        let copy = found.as_ref().and_then(|f| f.event.clone());
        let hidden_in = found.as_ref().and_then(|f| f.hidden_in.clone());
        let copy_read = match &found {
            Some(f) if series_held => {
                let (raw, key, own_text) = (f.raw.clone(), f.key.clone(), own.clone());
                let day_key = invite.key.clone();
                blocking(move || read_day(&raw, &key, &part, &day_key, &own_text, now)).await?
            }
            Some(f) => {
                let (raw, key, own_text) = (f.raw.clone(), f.key.clone(), own.clone());
                let data = f.event.as_ref().map(|e| e.data.clone());
                blocking(move || {
                    let index = data
                        .and_then(|d| serde_json::from_str::<Indexed>(&d).ok())
                        .or_else(|| index_of(&raw, &key));
                    (
                        edit::meeting_of(&raw, &key, &own_text),
                        itip::version_of(&raw, &key),
                        index,
                        None,
                    )
                })
                .await?
            }
            None => (None, None, None, None),
        };
        let (facts, copy_version, copy_index, day) = copy_read;
        let invite_version = (invite.sequence, invite.stamp);
        // Removed by the person (a copy under Recently Deleted that is not
        // older than this invitation): not new again.
        let removed = if found.is_none() && invite.method == Method::Request {
            self.removed_earlier(account, &own, &invite.uid, &invite.key, invite_version)
                .await?
        } else {
            false
        };
        // The person's own copy added without answering (Meetings D3,
        // review L1): under a `UID` of its own, found again by it.
        let added = if found.is_none() && invite.method != Method::Reply && !invite.occurrence {
            let organizer = invite.organizer.as_ref().map_or("", |o| o.address.as_str());
            self.added_copy(account, &own, organizer, &invite.uid)
                .await?
        } else {
            false
        };
        let kind = match invite.method {
            Method::Reply => InvitationKind::Reply,
            Method::Cancel => InvitationKind::Cancel,
            Method::Request => match (&found, copy_version) {
                (None, _) => InvitationKind::New,
                (Some(_), Some(v)) if itip::is_newer(invite_version, v) => InvitationKind::Update,
                (Some(_), _) => InvitationKind::Current,
            },
        };
        // An invitation older than the copy: the calendar has the newer one.
        let outdated = kind == InvitationKind::Current
            && copy_version.is_some_and(|v| itip::is_newer(v, invite_version));
        let addressed_to_you = invite.everyone.iter().any(|(a, _)| *a == own);
        // The list it came through (shown only, never answered as).
        // Recheck N3: only a checked address that is both in the mail's To
        // or Cc and among the people invited (a group one first), never
        // free text from the invitation.
        let via = if addressed_to_you || invite.method == Method::Reply {
            None
        } else {
            let sent_to: Vec<String> = msg
                .to
                .iter()
                .chain(msg.cc.iter())
                .map(|a| a.address.trim().to_lowercase())
                .filter(|a| {
                    *a != own
                        && edit::attendee_address_ok(a)
                        && invite.everyone.iter().any(|(x, _)| x == a)
                })
                .collect();
            sent_to
                .iter()
                .find(|a| invite.groups.contains(a))
                .or_else(|| sent_to.first())
                .cloned()
        };
        let your_answer = match &facts {
            Some(f) => f.answer.as_deref().map(partstat_of),
            None => invite
                .everyone
                .iter()
                .find(|(a, _)| *a == own)
                .map(|(_, answer)| partstat_of(answer)),
        };
        // The times shown: the invitation's, else (a reply or a
        // cancellation without them) the copy's.
        let shown = invite.indexed.as_ref().or(copy_index.as_ref());
        let times_known = shown.is_some();
        let (start, end, all_day, start_date, end_date) =
            shown.map_or((0, 0, false, None, None), itip::times_of);
        let changes = match (kind, &copy_index) {
            (InvitationKind::Update, Some(old)) => Some(changes_of(old, invite.indexed.as_ref())),
            (InvitationKind::Current, Some(old)) if outdated => {
                Some(changes_of(old, invite.indexed.as_ref()))
            }
            _ => None,
        };
        let reply = match (kind, invite.attendees.first()) {
            (InvitationKind::Reply, Some(a)) => {
                let answer = partstat_of(&a.answer);
                let code = answer_code(answer);
                Some(ReplyFacts {
                    name: a.name.clone(),
                    address: a.address.clone(),
                    answer,
                    recorded: copy_index.as_ref().is_some_and(|ev| {
                        ev.answers
                            .iter()
                            .any(|(x, c)| *x == a.address && *c == code)
                            || ev.more_answer(&a.address) == Some(code)
                    }),
                    tally: copy_index.as_ref().map_or_else(Tally::default, tally_of),
                })
            }
            _ => None,
        };
        let calendars: Vec<(DavCollectionId, String)> = if kind == InvitationKind::New {
            let visible = self.visible().await?;
            let owner = self.owner.clone();
            self.db()
                .read(move |s| s.own_event_calendars(&owner, &visible, account, MAX_COPIES * 4))
                .await?
                .into_iter()
                .filter(|(c, shown)| *shown && !c.read_only)
                .map(|(c, _)| (c.id, c.name))
                .collect()
        } else {
            Vec::new()
        };
        let client = facts.as_ref().is_some_and(|f| f.client_replies);
        let replies_by = match kind {
            InvitationKind::New => Some(RepliesBy::Wemailit),
            InvitationKind::Current | InvitationKind::Update => Some(if client {
                RepliesBy::Wemailit
            } else {
                RepliesBy::Server
            }),
            InvitationKind::Cancel | InvitationKind::Reply => None,
        };
        let same_organizer = facts.as_ref().is_some_and(|f| {
            f.invited
                && f.organizer_address.as_deref().map(str::to_lowercase)
                    == organizer.as_ref().map(|o| o.address.clone())
        });
        let read_only = copy.as_ref().is_some_and(|c| c.calendar.read_only);
        let cancelled = facts.as_ref().is_some_and(|f| f.cancelled);
        let (actions, reason) = decide(&Decide {
            kind,
            outdated,
            junk,
            one_from,
            sender_matches,
            organizers_agree: invite.organizers_agree,
            organizer_is_own: organizer.as_ref().is_some_and(|o| o.address == own),
            has_organizer: organizer.is_some(),
            occurrence: invite.occurrence,
            series_held,
            day: day.map(|d| d.in_series),
            addressed: addressed_to_you || facts.as_ref().is_some_and(|f| f.answer.is_some()),
            own_copy: facts
                .as_ref()
                .is_some_and(|f| f.organizer_address.is_none() && !f.organizer),
            range,
            added,
            added_name: invite
                .uid
                .trim()
                .to_ascii_lowercase()
                .starts_with(ADDED_UID_PREFIX),
            item: invite.item.is_some(),
            hidden_in: hidden_in.clone(),
            removed,
            same_organizer,
            read_only,
            cancelled,
            client,
            cancel_applies: copy_version.is_some_and(|v| itip::cancel_applies(invite_version, v)),
            has_copy: found.is_some(),
        });
        let conflicts = if invite.method == Method::Reply || invite.indexed.is_none() {
            Vec::new()
        } else {
            let zone = match zone {
                Some(z) => z,
                None => self
                    .calendar_settings()
                    .await
                    .ok()
                    .and_then(|s| s.time_zone)
                    .unwrap_or_else(|| "UTC".to_owned()),
            };
            self.conflicts(
                (start, end),
                (start_date.as_deref(), end_date.as_deref()),
                &zone,
                copy.as_ref().map(|c| c.id),
            )
            .await
        };
        let card = InvitationCard {
            message: id,
            account,
            method: invite.method,
            kind,
            junk,
            summary: invite.summary.clone(),
            location: invite.location.clone(),
            start,
            end,
            all_day,
            start_date,
            end_date,
            time_zone: shown.and_then(shown_zone),
            repeats: shown.is_some_and(|i| i.repeats),
            occurrence: invite.occurrence,
            organizer_name: organizer.as_ref().and_then(|o| o.name.clone()),
            organizer_address: organizer.as_ref().map(|o| o.address.clone()),
            sender_address: sender,
            sender_matches,
            sender_verified,
            outdated,
            times_known,
            attendee_count: u32::try_from(invite.attendee_count).unwrap_or(u32::MAX),
            // Meetings D3 and D4: only the account's own address, and only
            // when neither the invitation nor the copy names it already.
            you_answer_as: (invite.method == Method::Request
                && !addressed_to_you
                && facts.as_ref().is_none_or(|f| f.answer.is_none()))
            .then(|| own.clone()),
            via,
            addressed_to_you,
            your_answer,
            event: copy.as_ref().map(|c| InvitationEvent {
                event: c.id,
                calendar: c.calendar.id,
                calendar_name: c.calendar.name.clone(),
                revision: c.etag.clone(),
                cancelled,
                read_only,
            }),
            changes,
            conflicts,
            reply,
            calendars,
            replies_by,
            actions,
            reason,
        };
        Ok(Some(Context {
            card,
            invite,
            copy,
            own,
            day,
        }))
    }

    /// The account's own copy of the event with `uid` and key `key`: stored
    /// here (writable calendars first, then the oldest), else asked of the
    /// calendar server in the account's own calendars, hidden ones too
    /// ([`Self::copy_on_server`]).
    async fn copy_of(&self, uid: &str, key: &str, account: AccountId) -> Result<Option<Found>> {
        let visible = self.visible().await?;
        let owner = self.owner.clone();
        let wanted = key.to_owned();
        let ids = self
            .db()
            .read(move |s| {
                s.calendar_events_with_key(&owner, &visible, account, &wanted, MAX_COPIES)
            })
            .await?;
        if let Some(first) = ids.first() {
            let e = self.writable_event(*first).await?;
            return Ok(Some(Found {
                raw: e.raw.clone(),
                key: e.event_key.clone(),
                event: Some(e),
                hidden_in: None,
            }));
        }
        self.copy_on_server(uid, key, account).await
    }

    /// Asks the calendar server for `uid` in the account's own calendars
    /// (at most [`MAX_LOOKUP_CALENDARS`], within [`LOOKUP_DEADLINE`]): an
    /// item holding key `key` in a shown calendar is stored and answered;
    /// one in a hidden calendar is answered with that calendar's name.
    /// No calendars known: none. Any failure is an error.
    async fn copy_on_server(
        &self,
        uid: &str,
        key: &str,
        account: AccountId,
    ) -> Result<Option<Found>> {
        let visible = self.visible().await?;
        let owner = self.owner.clone();
        let cals = self
            .db()
            .read(move |s| s.own_event_calendars(&owner, &visible, account, MAX_LOOKUP_CALENDARS))
            .await?;
        let Some(host) = cals.first().map(|(c, _)| c.host.clone()) else {
            return Ok(None);
        };
        let asked = cals.clone();
        let uid_text = uid.to_owned();
        let run = self.in_session(account, &host, async |session: &mut DavSession| {
            let mut out: Vec<(usize, Fetched)> = Vec::new();
            for (i, (cal, _)) in asked.iter().enumerate() {
                for item in crate::dav::sync::events_with_uid(
                    session,
                    &cal.href,
                    &uid_text,
                    MAX_LOOKUP_ITEMS,
                )
                .await?
                {
                    out.push((i, item));
                }
            }
            Ok(out)
        });
        let fetched = match tokio::time::timeout(LOOKUP_DEADLINE, run).await {
            Ok(done) => done?,
            Err(_) => {
                return Err(Error::Busy(
                    "Looking for this event in your calendars took too long; try again".into(),
                ))
            }
        };
        let wanted = key.to_owned();
        let hit = blocking(move || {
            fetched
                .into_iter()
                .find(|(_, f)| itip::version_of(&f.body, &wanted).is_some())
        })
        .await?;
        let Some((i, item)) = hit else {
            return Ok(None);
        };
        let Some((cal, shown)) = cals.into_iter().nth(i) else {
            return Ok(None);
        };
        if !shown {
            return Ok(Some(Found {
                event: None,
                raw: item.body,
                key: key.to_owned(),
                hidden_in: Some(cal.name),
            }));
        }
        let href_key = path_key(&item.href);
        let body = item.body.clone();
        self.store_item(&cal, item).await?;
        let owner = self.owner.clone();
        let (cal_id, event_key) = (cal.id, key.to_owned());
        let id = self
            .db()
            .read(move |s| s.calendar_event_by_key(&owner, cal_id, &href_key, &event_key))
            .await?;
        Ok(Some(match id {
            Some(id) => {
                let e = self.writable_event(id).await?;
                Found {
                    raw: e.raw.clone(),
                    key: e.event_key.clone(),
                    event: Some(e),
                    hidden_in: None,
                }
            }
            // Found but not kept here (the storage caps): no actions.
            None => Found {
                event: None,
                raw: body,
                key: key.to_owned(),
                hidden_in: Some(cal.name),
            },
        }))
    }

    /// Whether the account `account` (address `own`) has the person's own
    /// copy of the invitation `uid` from `organizer` added without
    /// answering (Add To My Calendar Only, [`added_uid`]) in one of its own
    /// shown calendars. Only an event without an organizer counts (recheck
    /// N6: an invitation that took that `UID` is not "your own copy").
    async fn added_copy(
        &self,
        account: AccountId,
        own: &str,
        organizer: &str,
        uid: &str,
    ) -> Result<bool> {
        let visible = self.visible().await?;
        let owner = self.owner.clone();
        let key = crate::calendar::event::event_key(Some(&added_uid(own, organizer, uid)), None);
        let ids = self
            .db()
            .read(move |s| s.calendar_events_with_key(&owner, &visible, account, &key, 4))
            .await?;
        for id in ids {
            let Ok(e) = self.writable_event(id).await else {
                continue;
            };
            if blocking(move || !edit::has_organizer(&e.raw)).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether the person removed the event with `uid` and key `key` of
    /// account `account` (a copy under Recently Deleted) that is not older
    /// than the invitation `version`. Only a copy of the meeting counts (one
    /// with an organizer other than `own`): never the person's own copy
    /// added without answering (review L1).
    async fn removed_earlier(
        &self,
        account: AccountId,
        own: &str,
        uid: &str,
        key: &str,
        version: (i64, Option<i64>),
    ) -> Result<bool> {
        let owner = self.owner.clone();
        // Only to narrow the search: the start of the UID that a line folded
        // at 75 octets still holds whole (recheck N9). Every copy found is
        // then matched on its parsed, unfolded UID and day (`version_of`).
        let mut cut = uid.len().min(UID_NEEDLE_BYTES);
        while !uid.is_char_boundary(cut) {
            cut -= 1;
        }
        let needle = format!("UID:{}", &uid[..cut]).into_bytes();
        let raws = self
            .db()
            .read(move |s| {
                s.deleted_events_holding(&owner, account, &needle, MAX_DELETED_LOOKED_AT)
            })
            .await?;
        let (key, own) = (key.to_owned(), own.to_owned());
        blocking(move || {
            raws.iter().any(|raw| {
                itip::version_of(raw, &key).is_some_and(|v| !itip::is_newer(version, v))
                    && edit::meeting_of(raw, &key, &own).is_some_and(|m| m.invited)
            })
        })
        .await
    }

    /// Events of the shown calendars overlapping `[start, end)` (all day:
    /// the days `dates` in `zone`), not `skip`, at most [`MAX_CONFLICTS`];
    /// none when they cannot be read.
    async fn conflicts(
        &self,
        (start, end): (i64, i64),
        dates: (Option<&str>, Option<&str>),
        zone: &str,
        skip: Option<CalendarEventId>,
    ) -> Vec<Conflict> {
        let (zone, tz) = match viewer_zone(zone) {
            Ok(tz) => (zone.to_owned(), tz),
            Err(_) => ("UTC".to_owned(), jiff::tz::TimeZone::UTC),
        };
        let (start, end) = match dates {
            (Some(first), Some(after)) => {
                match (local_midnight(first, &tz), local_midnight(after, &tz)) {
                    (Some(s), Some(e)) => (s, e),
                    _ => (start, end),
                }
            }
            _ => (start, end),
        };
        if end <= start || end - start > MAX_RANGE_SECONDS {
            return Vec::new();
        }
        let Ok(range) = self
            .calendar_events(EventQuery {
                from: start,
                to: end,
                time_zone: zone,
                show_declined: false,
            })
            .await
        else {
            return Vec::new();
        };
        range
            .occurrences
            .into_iter()
            .filter(|o| Some(o.event) != skip && !o.free && o.start < end && o.end > start)
            .take(MAX_CONFLICTS)
            .map(|o| Conflict {
                event: o.event,
                summary: o.summary,
                start: o.start,
                end: o.end,
                all_day: o.all_day,
                start_date: o.start_date,
                end_date: o.end_date,
            })
            .collect()
    }

    /// [`OwnerHandle::message_invitation`](crate::OwnerHandle::message_invitation).
    pub(crate) async fn message_invitation(
        &self,
        id: MessageId,
        time_zone: Option<String>,
    ) -> Result<Option<InvitationCard>> {
        if let Some(z) = &time_zone {
            viewer_zone(z)?;
        }
        Ok(self
            .invitation_context(id, time_zone)
            .await?
            .map(|c| c.card))
    }

    /// The card of `id` now (best effort, after an action).
    async fn card_now(&self, id: MessageId) -> Option<Box<InvitationCard>> {
        self.message_invitation(id, None)
            .await
            .ok()
            .flatten()
            .map(Box::new)
    }

    /// Sends the answer `answer` of `own` to the organizer of item `raw`
    /// (iMIP, through the normal send path).
    pub(super) async fn send_answer(
        &self,
        account: AccountId,
        raw: Vec<u8>,
        own: &str,
        answer: PartStat,
        comment: Option<String>,
    ) -> Result<()> {
        let text = partstat_text(answer).ok_or_else(answer_problem)?;
        let (own_text, now) = (own.to_owned(), unix_now());
        let reply = blocking(move || itip::reply(&raw, &own_text, text, comment.as_deref(), now))
            .await?
            .ok_or_else(|| not_actionable("WeMailIt cannot answer this invitation"))?;
        let word = match answer {
            PartStat::Accepted => "Accepted",
            PartStat::Tentative => "Tentative",
            _ => "Declined",
        };
        let said = match answer {
            PartStat::Accepted => "accepted",
            PartStat::Tentative => "tentatively accepted",
            _ => "declined",
        };
        let draft = Draft {
            to: vec![EmailAddress {
                name: reply.organizer_name.clone(),
                address: reply.organizer.clone(),
            }],
            subject: if reply.summary.is_empty() {
                word.to_owned()
            } else {
                format!("{word}: {}", reply.summary)
            },
            text: format!("{own} has {said} this invitation.\r\n"),
            ..Draft::default()
        };
        self.send_with_calendar(
            account,
            draft,
            CalendarPart {
                method: "REPLY",
                text: reply.text,
            },
        )
        .await
        .map(|_| ())
    }

    /// Sends an answer WeMailIt sends (counted against `gate` as one), and
    /// says how it went: sent, or failed with the reason (client-safe).
    async fn send_counted(
        &self,
        gate: &SendGate,
        account: AccountId,
        raw: Vec<u8>,
        own: &str,
        answer: PartStat,
        comment: Option<String>,
    ) -> (ReplyStatus, Option<String>) {
        gate.count(1);
        match self.send_answer(account, raw, own, answer, comment).await {
            Ok(()) => (ReplyStatus::Sent, None),
            Err(err) => {
                tracing::info!(
                    owner = %self.owner,
                    account = %account,
                    error = %err,
                    "an answer could not be sent"
                );
                (ReplyStatus::Failed, Some(self.client_error(&err).message))
            }
        }
    }

    /// Writes `body` over the stored event `e` (its version `etag`), and
    /// stores the item written.
    async fn write_over(
        &self,
        e: &WritableEvent,
        body: Vec<u8>,
        etag: String,
    ) -> Result<AnswerOutcome> {
        if body.len() > MAX_EVENT_ITEM_BYTES {
            return Err(refused(NotEditable::TooLarge));
        }
        let put = self
            .put_item(&e.calendar, &e.href, body.clone(), Condition::IfMatch(etag))
            .await?;
        Ok(match put {
            Put::Done { fetched, etag } => {
                let item = fetched.unwrap_or_else(|| Fetched {
                    href: e.href.clone(),
                    key: e.href_key.clone(),
                    etag,
                    body,
                });
                if let Err(err) = self.store_item(&e.calendar, item).await {
                    tracing::info!(
                        owner = %self.owner,
                        account = %e.calendar.account,
                        error = %err,
                        "an answered event could not be stored here"
                    );
                }
                AnswerOutcome::Saved
            }
            Put::Changed(fetched) => {
                if let Some(item) = fetched {
                    let _ = self.store_item(&e.calendar, item).await;
                }
                AnswerOutcome::Changed
            }
            Put::Gone => {
                self.forget_item(&e.calendar, &e.href_key).await?;
                AnswerOutcome::Gone
            }
        })
    }

    /// Writes the answer `answer` into the account's event `e` (version
    /// `etag`) and has it reach the organizer when `send_reply`: by the
    /// calendar server, or by WeMailIt for an event it answers for (checked
    /// and counted against `gate`). Not sending marks the event so the
    /// server never sends for it.
    async fn answer_event(
        &self,
        e: &WritableEvent,
        etag: String,
        own: &str,
        (answer, send_reply, comment): (PartStat, bool, Option<String>),
        gate: &SendGate,
    ) -> Result<(AnswerOutcome, ReplyStatus, Option<String>)> {
        let text = partstat_text(answer).ok_or_else(answer_problem)?;
        let (raw, key, own_text) = (e.raw.clone(), e.event_key.clone(), own.to_owned());
        let (facts, body) = blocking(move || {
            let facts = edit::meeting_of(&raw, &key, &own_text).ok_or(NotEditable::Unreadable)?;
            let client = facts.client_replies || !send_reply;
            let body = itip::with_answer(&raw, &own_text, text, client)?;
            Ok::<_, NotEditable>((facts, body))
        })
        .await?
        .map_err(refused)?;
        let by_us = facts.client_replies && send_reply;
        if by_us && !gate.check(1) {
            return Err(over_sending_limits());
        }
        let written = body.clone();
        let outcome = self.write_over(e, body, etag).await?;
        if outcome != AnswerOutcome::Saved {
            return Ok((outcome, ReplyStatus::NotSent, None));
        }
        if by_us {
            let (reply, why) = self
                .send_counted(gate, e.calendar.account, written, own, answer, comment)
                .await;
            return Ok((outcome, reply, why));
        }
        Ok((
            outcome,
            if send_reply {
                ReplyStatus::ByServer
            } else {
                ReplyStatus::NotSent
            },
            None,
        ))
    }

    /// [`OwnerHandle::answer_calendar_event`](crate::OwnerHandle::answer_calendar_event).
    pub(crate) async fn answer_calendar_event(
        &self,
        id: CalendarEventId,
        answer: PartStat,
        revision: String,
        send_reply: bool,
        answer_as_self: bool,
        gate: SendGate,
    ) -> Result<EventAnswer> {
        let e = self.writable_event(id).await?;
        if partstat_text(answer).is_none() {
            return Err(answer_problem());
        }
        if e.calendar.shared {
            return Err(not_actionable(
                "This event is in a calendar shared with you. Answer it in your own calendar",
            ));
        }
        if e.calendar.read_only {
            return Err(refused(NotEditable::ReadOnlyCalendar));
        }
        let Some(etag) = e.etag.clone() else {
            return Err(refused(NotEditable::NoVersion));
        };
        let own = self.own_address(e.calendar.account).await?;
        let (raw, key, own_text) = (e.raw.clone(), e.event_key.clone(), own.clone());
        let (facts, main_names, one_organizer) = blocking(move || {
            (
                edit::meeting_of(&raw, &key, &own_text),
                edit::main_names(&raw, &key, &own_text),
                edit::one_organizer(&raw),
            )
        })
        .await?;
        let facts = facts.ok_or_else(|| refused(NotEditable::Unreadable))?;
        if !facts.invited {
            return Err(not_actionable("This event is not an invitation to you"));
        }
        if facts.cancelled {
            return Err(refused(NotEditable::Cancelled));
        }
        // Review L7, in the calendar too: two organizers, nothing is done.
        if !one_organizer {
            return Err(not_actionable(
                "This event names more than one organizer, so WeMailIt does not answer it",
            ));
        }
        // Meetings D3 (review M1, recheck N4): an event whose main event
        // (the one the answer is about) does not name the account's address
        // is answered as it only on the person's choice.
        if (facts.answer.is_none() || !main_names) && !answer_as_self {
            return Err(Error::invalid_config(
                "answerAsSelf",
                "your address is not among the people invited; answer as your own address only \
                 by choosing Answer As",
            ));
        }
        if etag != revision {
            return Ok(EventAnswer {
                outcome: AnswerOutcome::Changed,
                reply: ReplyStatus::NotSent,
                reply_error: None,
                event: Some(id),
            });
        }
        let (outcome, reply, reply_error) = self
            .answer_event(&e, etag, &own, (answer, send_reply, None), &gate)
            .await?;
        Ok(EventAnswer {
            outcome,
            reply,
            reply_error,
            event: (outcome != AnswerOutcome::Gone).then_some(id),
        })
    }

    /// The context of message `id` for an action (404: no such message; a
    /// mail without an invitation is refused).
    async fn action_context(&self, id: MessageId) -> Result<Context> {
        self.invitation_context(id, None)
            .await?
            .ok_or_else(|| not_actionable("This message has no invitation WeMailIt reads"))
    }

    /// [`OwnerHandle::answer_invitation`](crate::OwnerHandle::answer_invitation).
    #[allow(clippy::too_many_lines)] // a new invitation or one in the calendar
    pub(crate) async fn answer_invitation(
        &self,
        id: MessageId,
        req: InvitationAnswer,
        gate: SendGate,
    ) -> Result<InvitationAction> {
        // Ids first: the mail, then a calendar named.
        self.message(id).await?;
        let target = match req.calendar {
            Some(cal) => Some(self.writable_cal(cal).await?),
            None => None,
        };
        // The answer itself, before anything is read.
        if partstat_text(req.answer).is_none() {
            return Err(answer_problem());
        }
        let ctx = self.action_context(id).await?;
        let card = ctx.card.clone();
        if !card.actions.answer {
            return Err(not_actionable(
                card.reason
                    .as_deref()
                    .unwrap_or("This invitation cannot be answered here"),
            ));
        }
        let comment = req.comment.trim().to_owned();
        if !comment.is_empty() {
            if !req.send_reply || card.replies_by != Some(RepliesBy::Wemailit) {
                return Err(Error::invalid_config(
                    "comment",
                    "a comment goes only with an answer WeMailIt sends",
                ));
            }
            if comment.chars().count() > itip::MAX_COMMENT_CHARS
                || comment
                    .chars()
                    .any(|c| c.is_control() && c != '\n' && c != '\r')
            {
                return Err(Error::invalid_config(
                    "comment",
                    "must be at most 500 characters without control characters",
                ));
            }
        }
        let comment = (!comment.is_empty()).then_some(comment);
        // Meetings D3: an invitation that does not name the account's
        // address is answered as it only on the person's explicit choice.
        if card.you_answer_as.is_some() && !req.answer_as_self {
            return Err(Error::invalid_config(
                "answerAsSelf",
                "your address is not among the people invited; answer as your own address only \
                 by choosing Answer As",
            ));
        }
        let account = card.account;
        match card.kind {
            InvitationKind::New => self.answer_new(id, &ctx, req, target, comment, &gate).await,
            InvitationKind::Current => {
                let e = ctx
                    .copy
                    .clone()
                    .ok_or_else(|| not_actionable("This event is no longer in your calendar"))?;
                let etag = e
                    .etag
                    .clone()
                    .ok_or_else(|| refused(NotEditable::NoVersion))?;
                if req.revision.as_deref() != Some(etag.as_str()) {
                    return Ok(InvitationAction {
                        outcome: InvitationOutcome::Changed,
                        reply: ReplyStatus::NotSent,
                        reply_error: None,
                        added: false,
                        event: Some(e.id),
                        deleted: None,
                        card: Some(Box::new(ctx.card)),
                    });
                }
                let (outcome, reply, reply_error) = self
                    .answer_event(
                        &e,
                        etag,
                        &ctx.own,
                        (req.answer, req.send_reply, comment),
                        &gate,
                    )
                    .await?;
                let _ = account;
                Ok(InvitationAction {
                    outcome: match outcome {
                        AnswerOutcome::Saved => InvitationOutcome::Saved,
                        AnswerOutcome::Changed => InvitationOutcome::Changed,
                        AnswerOutcome::Gone => InvitationOutcome::Gone,
                    },
                    reply,
                    reply_error,
                    added: false,
                    event: Some(e.id),
                    deleted: None,
                    card: self.card_now(id).await,
                })
            }
            _ => Err(not_actionable("This invitation cannot be answered here")),
        }
    }

    /// Answers the new invitation of message `id`: declined, nothing is
    /// added (only the answer is sent, when asked); accepted or tentative,
    /// it is added to `target` (a shown, writable calendar of the account's
    /// own, of the account the mail arrived in) and the answer sent.
    async fn answer_new(
        &self,
        id: MessageId,
        ctx: &Context,
        req: InvitationAnswer,
        target: Option<WritableCalendar>,
        comment: Option<String>,
        gate: &SendGate,
    ) -> Result<InvitationAction> {
        let account = ctx.card.account;
        let item = ctx
            .invite
            .item
            .clone()
            .ok_or_else(|| refused(NotEditable::Unreadable))?;
        if req.send_reply && !gate.check(1) {
            return Err(over_sending_limits());
        }
        if req.answer == PartStat::Declined {
            // Nothing is added; only the answer is sent.
            let (outcome, reply, reply_error) = if req.send_reply {
                match self
                    .send_counted(gate, account, item, &ctx.own, PartStat::Declined, comment)
                    .await
                {
                    (ReplyStatus::Sent, _) => (InvitationOutcome::Sent, ReplyStatus::Sent, None),
                    (status, why) => (InvitationOutcome::NotAdded, status, why),
                }
            } else {
                (InvitationOutcome::NotAdded, ReplyStatus::NotSent, None)
            };
            return Ok(InvitationAction {
                outcome,
                reply,
                reply_error,
                added: false,
                event: None,
                deleted: None,
                card: self.card_now(id).await,
            });
        }
        let cal = target.ok_or_else(|| Error::invalid_config("calendarId", "choose a calendar"))?;
        if cal.shared || !ctx.card.calendars.iter().any(|(c, _)| *c == cal.id) {
            return Err(not_actionable(
                "Add it to one of your own calendars of the account the invitation came to",
            ));
        }
        let text = partstat_text(req.answer).ok_or_else(answer_problem)?;
        let own = ctx.own.clone();
        let body = blocking(move || itip::with_answer(&item, &own, text, true))
            .await?
            .map_err(refused)?;
        let uid = crate::contacts::edit::new_uid()?;
        let href = member_href(&cal.href, &uid);
        let put = self
            .put_item(&cal, &href, body.clone(), Condition::IfNoneMatchAny)
            .await?;
        let Put::Done { fetched, etag } = put else {
            return Err(Error::Busy(
                "Adding the event did not work; try again".into(),
            ));
        };
        let item = fetched.unwrap_or_else(|| Fetched {
            href: href.clone(),
            key: path_key(&href),
            etag,
            body: body.clone(),
        });
        let kept = self.store_item(&cal, item).await.unwrap_or(false);
        let event = if kept {
            let owner = self.owner.clone();
            let (cal_id, href_key, key) = (cal.id, path_key(&href), ctx.invite.key.clone());
            self.db()
                .read(move |s| s.calendar_event_by_key(&owner, cal_id, &href_key, &key))
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        let (reply, reply_error) = if req.send_reply {
            self.send_counted(gate, account, body, &ctx.own, req.answer, comment)
                .await
        } else {
            (ReplyStatus::NotSent, None)
        };
        Ok(InvitationAction {
            outcome: InvitationOutcome::Saved,
            reply,
            reply_error,
            added: true,
            event,
            deleted: None,
            card: self.card_now(id).await,
        })
    }

    /// [`OwnerHandle::add_invitation_to_calendar`](crate::OwnerHandle::add_invitation_to_calendar):
    /// Add To My Calendar Only (Meetings D3). The new invitation of message
    /// `id`, which does not name the account's address, is added to
    /// `calendar` (a shown, writable calendar of the account's own, of the
    /// account the mail arrived in) as the person's own event, without
    /// organizer, people or `METHOD` (checked before it is written), so
    /// nothing is ever sent for it, by WeMailIt or the calendar server.
    /// Nothing is sent now either. The copy has a `UID` of its own (review
    /// L1: the organizer's `UID` stays free for a real invitation), made
    /// from the account and the invitation's `UID` ([`added_uid`]) so the
    /// card finds it again, and named [`edit::ADDED_FROM`] that `UID`. One
    /// Add at a time per invitation, written where a second one cannot be
    /// (review L3).
    #[allow(clippy::too_many_lines)] // one add, its checks in order
    pub(crate) async fn add_invitation_to_calendar(
        &self,
        id: MessageId,
        calendar: DavCollectionId,
    ) -> Result<InvitationAction> {
        // Ids first: the mail, then the calendar.
        self.message(id).await?;
        let cal = self.writable_cal(calendar).await?;
        let ctx = self.action_context(id).await?;
        if !ctx.card.actions.add_only {
            return Err(not_actionable(ctx.card.reason.as_deref().unwrap_or(
                "This invitation is addressed to you; answer it instead",
            )));
        }
        if cal.shared || !ctx.card.calendars.iter().any(|(c, _)| *c == cal.id) {
            return Err(not_actionable(
                "Add it to one of your own calendars of the account the invitation came to",
            ));
        }
        let account = ctx.card.account;
        let _turn = AddTurn::take(
            &self.inner().invitations_adding,
            (self.owner.clone(), account, ctx.invite.uid.clone()),
        )
        .ok_or_else(|| {
            Error::Busy("This invitation is being added already; wait a moment".into())
        })?;
        // Added meanwhile (a second request just before this one).
        let organizer = ctx
            .invite
            .organizer
            .as_ref()
            .map_or_else(String::new, |o| o.address.clone());
        if self
            .added_copy(account, &ctx.own, &organizer, &ctx.invite.uid)
            .await?
        {
            return Err(not_actionable(
                "This event is in your calendar as your own copy, added without answering. \
                 Nothing is sent for it",
            ));
        }
        let item = ctx
            .invite
            .item
            .clone()
            .ok_or_else(|| refused(NotEditable::Unreadable))?;
        let source = ctx.invite.uid.clone();
        let uid = added_uid(&ctx.own, &organizer, &source);
        let (copy_uid, now) = (uid.clone(), unix_now());
        let body = blocking(move || {
            let body = crate::calendar::transfer::copy_as_own(
                &item,
                &copy_uid,
                now,
                Some(
                    "Added from an invitation without answering it. It does not follow the \
                     organizer's changes.",
                ),
            )?;
            let body = edit::mark_added_from(&body, &source)?;
            if crate::calendar::file::safe_to_send(&body) {
                Ok(body)
            } else {
                Err(NotEditable::Unreadable)
            }
        })
        .await?
        .map_err(refused)?;
        let href = member_href(&cal.href, &uid);
        let put = self
            .put_item(&cal, &href, body.clone(), Condition::IfNoneMatchAny)
            .await?;
        let (fetched, etag) = match put {
            Put::Done { fetched, etag } => (fetched, etag),
            // Already there (an earlier Add whose answer was lost): one copy.
            Put::Changed(fetched) => {
                if let Some(item) = fetched {
                    let _ = self.store_item(&cal, item).await;
                }
                return Ok(InvitationAction {
                    outcome: InvitationOutcome::Changed,
                    reply: ReplyStatus::NotSent,
                    reply_error: None,
                    added: false,
                    event: None,
                    deleted: None,
                    card: self.card_now(id).await,
                });
            }
            Put::Gone => {
                return Err(Error::Busy(
                    "Adding the event did not work; try again".into(),
                ))
            }
        };
        let item = fetched.unwrap_or_else(|| Fetched {
            href: href.clone(),
            key: path_key(&href),
            etag,
            body,
        });
        let kept = self.store_item(&cal, item).await.unwrap_or(false);
        let event = if kept {
            let owner = self.owner.clone();
            let key = crate::calendar::event::event_key(Some(&uid), None);
            let (cal_id, href_key) = (cal.id, path_key(&href));
            self.db()
                .read(move |s| s.calendar_event_by_key(&owner, cal_id, &href_key, &key))
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        Ok(InvitationAction {
            outcome: InvitationOutcome::Saved,
            reply: ReplyStatus::NotSent,
            reply_error: None,
            added: true,
            event,
            deleted: None,
            card: self.card_now(id).await,
        })
    }

    /// The account's event the action on message `id` is about, checked
    /// against `revision`: `Err(action)` when it changed meanwhile.
    fn checked_copy(
        ctx: &Context,
        revision: &str,
    ) -> Result<std::result::Result<(WritableEvent, String), InvitationAction>> {
        let e = ctx
            .copy
            .clone()
            .ok_or_else(|| not_actionable("This event is not in your calendar"))?;
        let etag = e
            .etag
            .clone()
            .ok_or_else(|| refused(NotEditable::NoVersion))?;
        if etag != revision {
            return Ok(Err(InvitationAction {
                outcome: InvitationOutcome::Changed,
                reply: ReplyStatus::NotSent,
                reply_error: None,
                added: false,
                event: Some(e.id),
                deleted: None,
                card: Some(Box::new(ctx.card.clone())),
            }));
        }
        Ok(Ok((e, etag)))
    }

    /// Refuses an action on an invitation whose sender was not verified,
    /// unless the person confirmed it (a problem on `confirmUnverified`).
    fn check_verified(ctx: &Context, confirm_unverified: bool) -> Result<()> {
        if ctx.card.sender_verified || confirm_unverified {
            Ok(())
        } else {
            Err(Error::invalid_config(
                "confirmUnverified",
                "the sender could not be verified; confirm to go on",
            ))
        }
    }

    /// [`OwnerHandle::update_from_invitation`](crate::OwnerHandle::update_from_invitation).
    pub(crate) async fn update_from_invitation(
        &self,
        id: MessageId,
        revision: String,
        confirm_unverified: bool,
    ) -> Result<InvitationAction> {
        let ctx = self.action_context(id).await?;
        if !ctx.card.actions.update {
            return Err(not_actionable(ctx.card.reason.as_deref().unwrap_or(
                "This is not a newer version of an event in your calendar",
            )));
        }
        Self::check_verified(&ctx, confirm_unverified)?;
        let (e, etag) = match Self::checked_copy(&ctx, &revision)? {
            Ok(found) => found,
            Err(changed) => return Ok(changed),
        };
        let item = ctx
            .invite
            .item
            .clone()
            .ok_or_else(|| refused(NotEditable::Unreadable))?;
        let time_changed = ctx.card.changes.as_ref().is_some_and(|c| c.time_changed);
        let (raw, key, own) = (e.raw.clone(), e.event_key.clone(), ctx.own.clone());
        let body = match ctx.day {
            // One day of the series (Meetings D2): only that day changes,
            // with the earlier answer kept, also when its time changed (the
            // organizer still holds the answer to the series, and one day
            // cannot be answered on its own yet: review M2).
            Some(day) => {
                let answer = match ctx.card.your_answer {
                    Some(a @ (PartStat::Accepted | PartStat::Tentative | PartStat::Declined)) => {
                        partstat_text(a).unwrap_or("NEEDS-ACTION")
                    }
                    _ => "NEEDS-ACTION",
                };
                let day_key = ctx.invite.key.clone();
                blocking(move || {
                    edit::with_invited_day(&raw, &key, day.frame, &item, &day_key, &own, answer)
                })
                .await?
            }
            None => {
                blocking(move || itip::updated_item(&raw, &item, &key, &own, time_changed)).await?
            }
        }
        .map_err(refused)?;
        let outcome = self.write_over(&e, body, etag).await?;
        Ok(InvitationAction {
            outcome: match outcome {
                AnswerOutcome::Saved => InvitationOutcome::Saved,
                AnswerOutcome::Changed => InvitationOutcome::Changed,
                AnswerOutcome::Gone => InvitationOutcome::Gone,
            },
            reply: ReplyStatus::NotSent,
            reply_error: None,
            added: false,
            event: Some(e.id),
            deleted: None,
            card: self.card_now(id).await,
        })
    }

    /// [`OwnerHandle::remove_from_invitation`](crate::OwnerHandle::remove_from_invitation).
    pub(crate) async fn remove_from_invitation(
        &self,
        id: MessageId,
        revision: String,
        confirm_unverified: bool,
    ) -> Result<InvitationAction> {
        let ctx = self.action_context(id).await?;
        if !ctx.card.actions.remove {
            return Err(not_actionable(ctx.card.reason.as_deref().unwrap_or(
                "This cancellation is not for an event in your calendar",
            )));
        }
        Self::check_verified(&ctx, confirm_unverified)?;
        let (e, etag) = match Self::checked_copy(&ctx, &revision)? {
            Ok(found) => found,
            Err(changed) => return Ok(changed),
        };
        let event = e.id;
        if let Some(day) = ctx.day {
            return self.remove_day(id, e, etag, day).await;
        }
        let answer = self
            .delete_whole(e, etag, &ctx.own, WholeDelete::told(Some(false)))
            .await?;
        let (outcome, deleted) = match answer {
            EventDelete::Deleted { copy, .. } => (InvitationOutcome::Deleted, copy),
            EventDelete::Gone { copy, .. } => (InvitationOutcome::Gone, copy),
            EventDelete::Unavailable { copy, .. } => (InvitationOutcome::Unavailable, copy),
            EventDelete::CopyNotKept => (InvitationOutcome::CopyNotKept, None),
            EventDelete::Changed(_) => (InvitationOutcome::Changed, None),
        };
        Ok(InvitationAction {
            outcome,
            reply: ReplyStatus::NotSent,
            reply_error: None,
            added: false,
            event: (outcome == InvitationOutcome::Changed).then_some(event),
            deleted,
            card: self.card_now(id).await,
        })
    }

    /// Remove This Day (Meetings D2): the day the organizer cancelled is
    /// left out of the account's copy `e` of the series (version `etag`);
    /// nothing is sent. That day is first kept under Recently Deleted for
    /// 30 days as an event of its own (its time, place, notes and
    /// reminders, without organizer or people, under a new `UID`, so
    /// putting it back sends nothing): no copy, no change (as Delete This
    /// Event Only). The copy is dropped again when the series changed
    /// meanwhile, and kept when the server did not answer (Put Back then
    /// sees whether the day is still there).
    #[allow(clippy::too_many_lines)] // the copy first, then the write, in order
    async fn remove_day(
        &self,
        id: MessageId,
        e: WritableEvent,
        etag: String,
        day: Day,
    ) -> Result<InvitationAction> {
        let now = unix_now();
        let copy_uid = crate::contacts::edit::new_uid()?;
        let (raw, key, cal_href) = (e.raw.clone(), e.event_key.clone(), e.calendar.href.clone());
        let (body, copy_href, item, facts, day_key) = blocking(move || {
            let body = edit::remove_cancelled_day(&raw, &key, day.frame)?;
            // The day as an event: its changed copy, else made first.
            let (source, day_key) = match edit::override_at(&raw, &key, day.frame) {
                Some(k) => (raw.clone(), k),
                None => edit::with_override(&raw, &key, day.frame, now)?,
            };
            let detached = edit::detached_occurrence(&source, &day_key, &copy_uid, now)?;
            let item = crate::calendar::transfer::copy_as_own(&detached, &copy_uid, now, None)?;
            // Security recheck N1: the copy is written as it is by Put Back,
            // so it must name nobody, also in lines WeMailIt does not read
            // (a grouped `X.ATTENDEE`, a lone CR, a nested component). If it
            // cannot be made safe, nothing is removed.
            if !crate::calendar::file::safe_to_send(&item) {
                return Err(NotEditable::Unreadable);
            }
            let (summary, start, all_day, start_date) = edit::summary_of(&item);
            Ok::<_, NotEditable>((
                body,
                member_href(&cal_href, &copy_uid),
                item,
                crate::store::DeletedEventFacts {
                    summary,
                    start,
                    all_day,
                    start_date,
                },
                day_key,
            ))
        })
        .await?
        .map_err(refused)?;
        if body.len() > MAX_EVENT_ITEM_BYTES {
            return Err(refused(NotEditable::TooLarge));
        }
        let (owner, c, series_href) = (self.owner.clone(), e.calendar.clone(), e.href.clone());
        let frame = day.frame;
        let at = unix_now();
        let kept = self
            .db()
            .call(move |s| {
                s.keep_deleted_event_copy(
                    &owner,
                    &c,
                    (&copy_href, Some((&series_href, &day_key, Some(frame)))),
                    &item,
                    &facts,
                    at,
                )
            })
            .await?;
        let crate::store::KeptCopy::Kept(copy) = kept else {
            return Ok(InvitationAction {
                outcome: InvitationOutcome::CopyNotKept,
                reply: ReplyStatus::NotSent,
                reply_error: None,
                added: false,
                event: Some(e.id),
                deleted: None,
                card: self.card_now(id).await,
            });
        };
        let account = e.calendar.account;
        let outcome = match self.write_over(&e, body, etag).await {
            Ok(outcome) => outcome,
            // Nothing was tried: the copy goes again. (Not `TooMany`: it can
            // come while reading the answer, after the server applied the
            // change; recheck N2.)
            Err(
                err @ (Error::Refused(_)
                | Error::InvalidConfig { .. }
                | Error::Busy(_)
                | Error::NotFound { .. }),
            ) => {
                self.db()
                    .call(move |s| s.remove_deleted_event(account, copy))
                    .await?;
                return Err(err);
            }
            Err(err) => {
                tracing::info!(
                    owner = %self.owner,
                    account = %account,
                    error = %err,
                    "removing a cancelled day got no answer; its copy is kept"
                );
                return Ok(InvitationAction {
                    outcome: InvitationOutcome::Unavailable,
                    reply: ReplyStatus::NotSent,
                    reply_error: None,
                    added: false,
                    event: Some(e.id),
                    deleted: Some(copy),
                    card: self.card_now(id).await,
                });
            }
        };
        if outcome == AnswerOutcome::Changed {
            self.db()
                .call(move |s| s.remove_deleted_event(account, copy))
                .await?;
        }
        Ok(InvitationAction {
            outcome: match outcome {
                AnswerOutcome::Saved => InvitationOutcome::Saved,
                AnswerOutcome::Changed => InvitationOutcome::Changed,
                AnswerOutcome::Gone => InvitationOutcome::Gone,
            },
            reply: ReplyStatus::NotSent,
            reply_error: None,
            added: false,
            event: (outcome != AnswerOutcome::Gone).then_some(e.id),
            deleted: (outcome != AnswerOutcome::Changed).then_some(copy),
            card: self.card_now(id).await,
        })
    }
}

/// What decides the actions of a card.
#[allow(clippy::struct_excessive_bools)] // one fact per flag
struct Decide {
    kind: InvitationKind,
    /// Older than the copy (kind `Current`).
    outdated: bool,
    junk: bool,
    one_from: bool,
    sender_matches: bool,
    organizers_agree: bool,
    organizer_is_own: bool,
    has_organizer: bool,
    occurrence: bool,
    /// One day of a series: the series is in the calendar.
    series_held: bool,
    /// One day of a series held in the calendar: whether that day is one
    /// of the series' (Meetings D2).
    day: Option<bool>,
    /// The invitation, or the copy, names the account's address (Meetings
    /// D3: else Add To My Calendar Only is offered first).
    addressed: bool,
    /// The copy names no organizer: the person's own copy, added without
    /// answering (Meetings D3).
    own_copy: bool,
    /// One day whose `RECURRENCE-ID` has a `RANGE` (that day and every
    /// later one): never acted on (review M3).
    range: bool,
    /// The person added this invitation as their own copy without
    /// answering (Add To My Calendar Only, under a `UID` of its own).
    added: bool,
    /// The invitation's `UID` starts with the name WeMailIt gives its own
    /// copies (recheck N6): never acted on.
    added_name: bool,
    item: bool,
    /// The copy is in this hidden calendar.
    hidden_in: Option<String>,
    /// The person removed this event (and the invitation is not newer).
    removed: bool,
    same_organizer: bool,
    read_only: bool,
    cancelled: bool,
    /// WeMailIt answers for the copy (`SCHEDULE-AGENT=CLIENT`).
    client: bool,
    cancel_applies: bool,
    has_copy: bool,
}

/// The actions of a card and why there are none.
fn decide(d: &Decide) -> (InvitationActions, Option<String>) {
    let none = InvitationActions::default();
    let why = |text: &str| (none, Some(text.to_owned()));
    if d.kind == InvitationKind::Reply {
        return (none, None);
    }
    if d.junk {
        return why("This message is in Junk. Move it out of Junk to answer it");
    }
    if !d.has_organizer {
        return why("This invitation names no organizer, so WeMailIt does not act on it");
    }
    if !d.one_from {
        return why("This message names more than one sender, so WeMailIt does not act on it");
    }
    if !d.sender_matches {
        return why("This was not sent by the organizer, so WeMailIt does not act on it");
    }
    if !d.organizers_agree {
        return why(
            "This invitation names more than one organizer, so WeMailIt does not act on it",
        );
    }
    if d.organizer_is_own {
        return why("You are the organizer of this event");
    }
    // An invitation that takes the name WeMailIt gives its own copies
    // (recheck N6): never matched to such a copy.
    if d.added_name {
        return why(
            "This invitation uses a name WeMailIt gives its own copies, so WeMailIt does not act \
             on it",
        );
    }
    if d.occurrence && d.range {
        return why(
            "This is about this day and every day after it. WeMailIt changes one day only, so \
             nothing is offered here; answer it in SOGo",
        );
    }
    if d.occurrence {
        match d.day {
            // A cancellation already applied (Remove This Day), or a day
            // the series does not have (review L16).
            Some(false) if d.kind == InvitationKind::Cancel => {
                return why("This day is no longer in your calendar, so there is nothing to remove")
            }
            Some(false) => {
                return why(
                    "This is about a day that is not in the series in your calendar, so there \
                     is nothing to change. A day removed earlier cannot be put back from here",
                )
            }
            None if d.kind != InvitationKind::New || d.series_held => {
                return why(
                    "This is about one day of a series. WeMailIt answers one day from an \
                     invitation only when that day is new to you; answer it in SOGo",
                )
            }
            Some(true) | None => {}
        }
    }
    if let Some(name) = &d.hidden_in {
        return (
            none,
            Some(format!(
                "This event is in your calendar \u{201c}{name}\u{201d}, which is not shown \
                 here. Show that calendar to act on it"
            )),
        );
    }
    if d.removed && d.kind == InvitationKind::New {
        return why(
            "You removed this event from your calendar. Put it back from Recently Deleted to \
             answer it",
        );
    }
    // Your own copy, added without answering: an invitation that names you
    // stays answerable (review L1).
    if (d.has_copy && d.own_copy) || (!d.has_copy && d.added && !d.addressed) {
        return why(
            "This event is in your calendar as your own copy, added without answering. Nothing \
             is sent for it",
        );
    }
    if d.has_copy && !d.same_organizer {
        return why("The event in your calendar has another organizer, so it is not changed");
    }
    if d.read_only {
        return why("The event is in a read-only calendar");
    }
    decide_kind(d)
}

/// [`decide`] once nothing about the mail or the copy stops it: what each
/// kind offers.
fn decide_kind(d: &Decide) -> (InvitationActions, Option<String>) {
    let none = InvitationActions::default();
    let why = |text: &str| (none, Some(text.to_owned()));
    let answer = InvitationActions {
        answer: true,
        ..none
    };
    match d.kind {
        InvitationKind::New => {
            if d.item {
                // Not addressed to the account (a list, another address):
                // Add To My Calendar Only first; answering is a deliberate
                // Answer As (Meetings D3). Not for one day alone.
                let add_only = !d.addressed && !d.occurrence;
                (InvitationActions { add_only, ..answer }, None)
            } else {
                why("WeMailIt cannot read this invitation safely")
            }
        }
        InvitationKind::Current if d.day.is_some() => why(
            "This is about one day of a series. Answering one day is not offered here yet; \
             answer it in SOGo",
        ),
        InvitationKind::Current => {
            if d.cancelled {
                why("This event was cancelled")
            } else if d.outdated {
                why(
                    "This invitation was changed later. Your calendar has the newer version; \
                     answer it there",
                )
            } else {
                (answer, None)
            }
        }
        InvitationKind::Update => {
            if !d.item {
                why("WeMailIt cannot read this invitation safely")
            } else if !d.client {
                why(
                    "Your calendar server updates this event itself; it shows the new version \
                     after the next calendar sync",
                )
            } else {
                (
                    InvitationActions {
                        update: true,
                        ..none
                    },
                    Some("Update your calendar first, then answer".to_owned()),
                )
            }
        }
        InvitationKind::Cancel => {
            if !d.has_copy {
                why("This event is not in your calendar")
            } else if d.day.is_some() && !d.client {
                // A day the calendar server answers for: it removes it
                // itself, and a change made here could have it answer.
                why(
                    "Your calendar server updates this event itself; it shows the change after \
                     the next calendar sync",
                )
            } else if !d.cancel_applies {
                why("This cancellation is older than the event in your calendar")
            } else {
                (
                    InvitationActions {
                        remove: true,
                        ..none
                    },
                    None,
                )
            }
        }
        InvitationKind::Reply => (none, None),
    }
}

#[cfg(test)]
mod decide_tests {
    use super::*;

    fn base(kind: InvitationKind) -> Decide {
        Decide {
            kind,
            outdated: false,
            junk: false,
            one_from: true,
            sender_matches: true,
            organizers_agree: true,
            organizer_is_own: false,
            has_organizer: true,
            occurrence: false,
            series_held: false,
            day: None,
            addressed: true,
            own_copy: false,
            range: false,
            added: false,
            added_name: false,
            item: true,
            hidden_in: None,
            removed: false,
            same_organizer: true,
            read_only: false,
            cancelled: false,
            client: true,
            cancel_applies: true,
            has_copy: kind != InvitationKind::New,
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one case after another
    fn hostile_invitations_get_no_actions() {
        for kind in [
            InvitationKind::New,
            InvitationKind::Current,
            InvitationKind::Update,
            InvitationKind::Cancel,
        ] {
            for d in [
                Decide {
                    junk: true,
                    ..base(kind)
                },
                Decide {
                    one_from: false,
                    ..base(kind)
                },
                Decide {
                    sender_matches: false,
                    ..base(kind)
                },
                Decide {
                    organizers_agree: false,
                    ..base(kind)
                },
                Decide {
                    has_organizer: false,
                    ..base(kind)
                },
                Decide {
                    organizer_is_own: true,
                    ..base(kind)
                },
                Decide {
                    occurrence: true,
                    series_held: true,
                    ..base(kind)
                },
                Decide {
                    hidden_in: Some("Personal".into()),
                    ..base(kind)
                },
                Decide {
                    read_only: true,
                    ..base(kind)
                },
                // Recheck N6: the name of WeMailIt's own copies.
                Decide {
                    added_name: true,
                    ..base(kind)
                },
            ] {
                let (actions, reason) = decide(&d);
                assert_eq!(actions, InvitationActions::default(), "{kind:?}");
                assert!(reason.is_some());
            }
        }
        // Another organizer than the copy's: never changes it.
        let (a, _) = decide(&Decide {
            same_organizer: false,
            ..base(InvitationKind::Cancel)
        });
        assert!(!a.remove);
        // An older cancellation does not remove.
        let (a, _) = decide(&Decide {
            cancel_applies: false,
            ..base(InvitationKind::Cancel)
        });
        assert!(!a.remove);
        // A removed event's old invitation is not new again.
        let (a, reason) = decide(&Decide {
            removed: true,
            ..base(InvitationKind::New)
        });
        assert!(!a.answer);
        assert!(reason.unwrap().contains("Recently Deleted"));
        // A copy the server schedules is updated by the server only.
        let (a, reason) = decide(&Decide {
            client: false,
            ..base(InvitationKind::Update)
        });
        assert!(!a.update);
        assert!(reason.unwrap().contains("server"));
        // An outdated invitation offers nothing.
        assert_eq!(
            decide(&Decide {
                outdated: true,
                ..base(InvitationKind::Current)
            })
            .0,
            InvitationActions::default()
        );
        // One day of a series: only a new day can be answered.
        for kind in [
            InvitationKind::Current,
            InvitationKind::Update,
            InvitationKind::Cancel,
        ] {
            let (a, _) = decide(&Decide {
                occurrence: true,
                ..base(kind)
            });
            assert_eq!(a, InvitationActions::default(), "{kind:?}");
        }
        // A day with a RANGE (this and every later day): nothing, whatever
        // the kind, with its own reason (review M3).
        for kind in [
            InvitationKind::New,
            InvitationKind::Update,
            InvitationKind::Cancel,
        ] {
            let (a, reason) = decide(&Decide {
                occurrence: true,
                range: true,
                series_held: kind != InvitationKind::New,
                day: (kind != InvitationKind::New).then_some(true),
                ..base(kind)
            });
            assert_eq!(a, InvitationActions::default(), "{kind:?}");
            assert!(reason.unwrap().contains("every day after it"));
        }
    }

    #[test]
    fn the_added_copys_name_is_stable_and_tied_to_you_and_the_organizer() {
        // Recheck N6: no account id in it (the same after adding the
        // account again), another organizer or address another name.
        let a = added_uid("Ada@Example.org", "boss@example.org", "review-7");
        assert!(a.starts_with(ADDED_UID_PREFIX));
        assert_eq!(
            a,
            added_uid("ada@example.org", "BOSS@example.org", " review-7 ")
        );
        assert_ne!(
            a,
            added_uid("ada@example.org", "eve@example.net", "review-7")
        );
        assert_ne!(
            a,
            added_uid("bea@example.org", "boss@example.org", "review-7")
        );
        assert_ne!(
            a,
            added_uid("ada@example.org", "boss@example.org", "review-8")
        );
    }

    #[test]
    fn an_added_copy_stops_only_what_does_not_name_you() {
        // Not addressed to the account: the own copy stops every action.
        for kind in [InvitationKind::New, InvitationKind::Cancel] {
            let (a, reason) = decide(&Decide {
                added: true,
                addressed: false,
                has_copy: false,
                ..base(kind)
            });
            assert_eq!(a, InvitationActions::default(), "{kind:?}");
            assert!(reason.unwrap().contains("your own copy"));
        }
        // A real invitation naming the account stays answerable.
        let (a, reason) = decide(&Decide {
            added: true,
            addressed: true,
            has_copy: false,
            ..base(InvitationKind::New)
        });
        assert!(a.answer && !a.add_only);
        assert_eq!(reason, None);
    }

    #[test]
    fn each_case_offers_its_own_action() {
        assert!(decide(&base(InvitationKind::New)).0.answer);
        assert!(decide(&base(InvitationKind::Current)).0.answer);
        let update = decide(&base(InvitationKind::Update)).0;
        assert!(update.update && !update.answer);
        assert!(decide(&base(InvitationKind::Cancel)).0.remove);
        assert_eq!(
            decide(&base(InvitationKind::Reply)).0,
            InvitationActions::default()
        );
        // A new day of a series the person does not have: its own event.
        assert!(
            decide(&Decide {
                occurrence: true,
                ..base(InvitationKind::New)
            })
            .0
            .answer
        );
    }
}
