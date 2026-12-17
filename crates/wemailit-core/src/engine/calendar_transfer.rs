//! Moving and copying an event to another calendar of the owner
//! (calendar-next.html, decisions 5 to 7; the rules are in
//! [`crate::calendar::transfer`]).
//!
//! - **Ids first**, as every calendar change: the event and the calendar
//!   are looked up within the owner and the accounts the scope sees; a
//!   foreign id is "not found".
//! - **Only into writable calendars**; only out of writable ones for a
//!   move (a read-only event can be copied).
//! - **Recorded first.** A move is written to the store (`calendar_transfers`)
//!   before anything is sent, so one that ends half done, whose outcome is
//!   not known, or that the program stopped between its steps is found again
//!   and shown with its choices ([`OpenTransfer`]).
//! - **Nothing is lost.** A server `MOVE` keeps a copy of the event under
//!   Recently Deleted first; copy-check-remove puts the copy in the new
//!   calendar, reads it back and compares it with what was sent
//!   ([`transfer::same_copy`]), and only then removes the original as a
//!   delete does (a copy under Recently Deleted first). The copy is hidden
//!   while the move runs and dropped when the move is confirmed (review H1):
//!   it stays, and can be put back, only when the move ended half done or
//!   unknown, and Put Back first looks whether the event reached the other
//!   calendar.
//! - **Only what is known.** A `MOVE` answer is read by its meaning
//!   ([`MoveOutcome`]); when it does not say (no answer, `5xx`, `404`), both
//!   calendars are read again before anything else is done or said, and the
//!   fallback copy starts only when the event is still in its calendar and
//!   not in the other.
//! - **Never over a newer version, never over something there.** The move
//!   and the delete carry `If-Match` with the version read; a copy and a
//!   `MOVE` never write over an item already at their address.
//! - **Nobody is told.** A meeting (any attendee, or someone else's
//!   organizer, in any of its events) moves only by `MOVE` within one
//!   account; an event of the account's own with only its organizer line
//!   loses that line when it moves to another account; a copy has no people.

use std::sync::OnceLock;

use super::calendar_write::{blocking, fetch_one, refused, reread, Put, Reread, WholeDelete};
use super::contacts::unix_now;
use super::Scope;
use crate::calendar::edit::{self, NotEditable};
use crate::calendar::transfer::{
    self, EventTransfer, HalfDone, MovePlan, MoveWay, OpenTransfer, Place, TransferChoice,
    TransferMode, TransferResolved,
};
use crate::calendar::write::EventDelete;
use crate::dav::client::{Condition, DavSession, MoveOutcome, MoveRefusal};
use crate::dav::path_key;
use crate::dav::sync::Fetched;
use crate::error::{Error, Result};
use crate::model::{CalendarEventId, DavCollectionId};
use crate::store::{
    DeletedEventFacts, KeptCopy, NewTransfer, TransferRow, WritableCalendar, WritableEvent,
};

/// The calendar chosen is read-only.
const TARGET_READ_ONLY: &str = "The calendar you chose is read-only for this account, so nothing \
                                can be added to it. Nothing was changed";
/// A meeting to another account (decision 6).
pub const MEETING_OTHER_ACCOUNT: &str = "A meeting with people cannot move to another account: \
                                         their answers would no longer reach you. Copy it there \
                                         without people instead. Nothing was changed";
/// A meeting the calendar server did not move.
pub const MEETING_NOT_MOVED: &str = "Your calendar server did not move this meeting to the other \
                                     calendar. WeMailIt does not copy and remove meetings with \
                                     people, because the server would send them invitations and \
                                     cancellations. Nothing was changed";
/// Something is at the address the event would get.
const NAME_TAKEN: &str = "Something with the same name is already in the calendar you chose (an \
                          earlier copy, perhaps). Nothing was changed";
/// `MOVE` answered `403`.
const MOVE_FORBIDDEN: &str = "Your calendar server answered that this account may not move the \
                              event to that calendar. Nothing was moved";
/// `MOVE` answered with a redirect.
const MOVE_REDIRECTED: &str = "Your calendar server answered the move with a redirect to another \
                               address, which WeMailIt never follows for a change. Nothing was \
                               moved";
/// `MOVE` answered `412` and the event could not be read again.
const MOVE_NOT_READ: &str = "Your calendar server did not move the event, and WeMailIt could not \
                             read it again to see why. Nothing was moved; try again in a moment";
/// A copy whose text could be read more than one way, or could still name
/// people (`file::safe_to_send`).
const COPY_UNSAFE: &str = "This event has lines WeMailIt cannot copy safely (they could send \
                           invitations). Nothing was copied";
/// A copy whose `PUT` got no answer and the calendar could not be read.
const COPY_NOT_KNOWN: &str = "WeMailIt could not tell whether the copy was saved. Look in the \
                              calendar you chose before trying again";

/// This run of the program: a move recorded as running by another run
/// stopped between its steps (review M8).
fn boot() -> &'static str {
    static BOOT: OnceLock<String> = OnceLock::new();
    BOOT.get_or_init(|| {
        crate::contacts::edit::new_uid().unwrap_or_else(|_| format!("run-{}", unix_now()))
    })
}

/// `name` in the calendar at `calendar`.
fn join(calendar: &str, name: &str) -> String {
    if calendar.ends_with('/') {
        format!("{calendar}{name}")
    } else {
        format!("{calendar}/{name}")
    }
}

/// Whether a read found the item (`None`: not known).
fn found(read: &Reread) -> Option<bool> {
    match read {
        Reread::Found(_) => Some(true),
        Reread::Missing => Some(false),
        Reread::Unknown => None,
    }
}

/// How the server's `MOVE` ended.
enum ServerMove {
    /// Moved (`201`/`204`).
    Done { copy: i64, fetched: Option<Fetched> },
    /// `412`: changed on the server, or the name is taken; the original as
    /// read again.
    Precondition(Reread),
    /// The server said no (its copy under Recently Deleted dropped again:
    /// nothing happened).
    Refused(MoveRefusal),
    /// Not known whether it moved: both calendars are read again.
    Unsure { copy: i64 },
    /// Ended before anything was sent.
    Answer(EventTransfer),
}

/// What a move is about, for the steps after the first.
struct Moving<'a> {
    e: &'a WritableEvent,
    to: &'a WritableCalendar,
    /// The recorded move.
    t: i64,
    /// Its address in the new calendar.
    href: String,
    summary: String,
    started_at: i64,
}

impl Scope {
    /// [`OwnerHandle::transfer_calendar_event`](crate::OwnerHandle::transfer_calendar_event).
    pub(crate) async fn transfer_calendar_event(
        &self,
        id: CalendarEventId,
        calendar: DavCollectionId,
        mode: TransferMode,
        revision: Option<String>,
    ) -> Result<EventTransfer> {
        let e = self.writable_event(id).await?;
        let to = self.writable_cal(calendar).await?;
        if to.id == e.calendar.id {
            return Err(Error::invalid_config(
                "calendarId",
                "the event is already in this calendar",
            ));
        }
        if to.read_only {
            return Err(Error::Refused(TARGET_READ_ONLY.into()));
        }
        match mode {
            TransferMode::Copy => self.copy_event(e, &to).await,
            TransferMode::Move => {
                let revision = revision.ok_or_else(|| {
                    Error::invalid_config("revision", "a move needs the version read")
                })?;
                self.move_event(e, &to, revision).await
            }
        }
    }

    /// Stores the item written at `href` of `cal` (as fetched, else as
    /// sent) and answers the id here of its event `key` (`None` when it
    /// could not be stored: the next sync shows it).
    pub(super) async fn store_written(
        &self,
        cal: &WritableCalendar,
        href: &str,
        fetched: Option<Fetched>,
        etag: Option<String>,
        body: Vec<u8>,
        key: String,
    ) -> Option<CalendarEventId> {
        let item = fetched.unwrap_or_else(|| Fetched {
            href: href.to_owned(),
            key: path_key(href),
            etag,
            body,
        });
        match self.store_item(cal, item).await {
            Ok(true) => {}
            Ok(false) => return None,
            Err(err) => {
                tracing::info!(
                    owner = %self.owner,
                    account = %cal.account,
                    error = %err,
                    "a moved or copied event could not be stored here"
                );
                return None;
            }
        }
        self.event_here(cal.id, href, key).await
    }

    /// The id here of event `key` of the item at `href` of calendar `cal`.
    async fn event_here(
        &self,
        cal: DavCollectionId,
        href: &str,
        key: String,
    ) -> Option<CalendarEventId> {
        let owner = self.owner.clone();
        let href_key = path_key(href);
        self.db()
            .read(move |s| s.calendar_event_by_key(&owner, cal, &href_key, &key))
            .await
            .ok()
            .flatten()
    }

    /// Reads the item at `href` of `cal` again in a session of its own.
    async fn reread_at(&self, cal: &WritableCalendar, href: &str) -> Reread {
        let (cal_href, href) = (cal.href.clone(), href.to_owned());
        self.in_session(cal.account, &cal.host, async |session: &mut DavSession| {
            Ok(reread(session, &cal_href, &href).await)
        })
        .await
        .unwrap_or(Reread::Unknown)
    }

    /// Drops copy `copy` of account `cal` under Recently Deleted (the
    /// original is still there, or the move is confirmed), logging a
    /// failure.
    async fn drop_copy(&self, cal: &WritableCalendar, copy: i64) {
        let account = cal.account;
        if let Err(err) = self
            .db()
            .call(move |s| s.remove_deleted_event(account, copy))
            .await
        {
            tracing::info!(
                owner = %self.owner,
                account = %account,
                error = %err,
                "a move's copy is still under Recently Deleted"
            );
        }
    }

    /// Forgets the recorded move `t` of the account of `cal`.
    async fn end_transfer(&self, cal: &WritableCalendar, t: i64) {
        let account = cal.account;
        if let Err(err) = self.db().call(move |s| s.end_transfer(account, t)).await {
            tracing::info!(
                owner = %self.owner,
                account = %account,
                error = %err,
                "a finished move is still recorded"
            );
        }
    }

    /// The move recorded as half done: `why`, `place` as read, the copy
    /// under Recently Deleted kept (`copy`), and the answer.
    #[allow(clippy::too_many_arguments)] // the move and every fact of how it ended
    async fn half(
        &self,
        m: &Moving<'_>,
        why: HalfDone,
        place: Place,
        event: Option<CalendarEventId>,
        copy: Option<i64>,
        can_remove: bool,
    ) -> Result<EventTransfer> {
        let (account, t) = (m.e.calendar.account, m.t);
        self.db()
            .call(move |s| {
                s.set_transfer_copy(account, t, copy)?;
                s.set_transfer_half(account, t, why.as_str())
            })
            .await?;
        Ok(EventTransfer::Half(Box::new(OpenTransfer {
            id: m.t,
            account,
            from_calendar: m.e.calendar.id,
            to_calendar: m.to.id,
            summary: m.summary.clone(),
            why,
            place,
            original: matches!(place, Place::Both | Place::SourceOnly | Place::Unknown)
                .then_some(m.e.id),
            event,
            can_remove,
            copy,
            started_at: m.started_at,
            split_at: None,
        })))
    }

    /// A copy of `e` as a new event of `to` (decision 7).
    async fn copy_event(&self, e: WritableEvent, to: &WritableCalendar) -> Result<EventTransfer> {
        let own = self.own_address(e.calendar.account).await?;
        let raw = e.raw.clone();
        let people = blocking(move || transfer::names_people(&raw)).await?;
        let now = unix_now();
        // Someone else's (read-only, shared) or a meeting: the copy says
        // where it came from.
        let note = (people || e.calendar.read_only || e.calendar.shared).then(|| {
            transfer::origin_note(
                &e.calendar.name,
                &own,
                &crate::calendar::time::date_text(now.div_euclid(86_400)),
                e.calendar.shared,
            )
        });
        let uid = crate::contacts::edit::new_uid()?;
        let (raw, item_uid) = (e.raw.clone(), uid.clone());
        let body = blocking(move || {
            transfer::copy_as_own(&raw, &item_uid, now, note.as_deref()).map(|body| {
                // The source may be a subscribed calendar (text from a
                // site): the same last check as an import (recheck N1).
                let safe = crate::calendar::file::safe_to_send(&body);
                (body, safe)
            })
        })
        .await?
        .map_err(refused)?;
        let (body, safe) = body;
        if !safe {
            return Err(Error::Refused(COPY_UNSAFE.into()));
        }
        let href = super::calendar_write::member_href(&to.href, &uid);
        let key = crate::calendar::event::event_key(Some(&uid), None);
        let put = match self
            .put_item(to, &href, body.clone(), Condition::IfNoneMatchAny)
            .await
        {
            Ok(put) => put,
            // No answer: the new calendar says whether it was saved
            // (review M3).
            Err(err) => {
                return match self.reread_at(to, &href).await {
                    Reread::Found(item) => {
                        let event = self
                            .store_written(to, &href, Some(item), None, body, key)
                            .await;
                        Ok(EventTransfer::Copied {
                            event,
                            without_people: people,
                        })
                    }
                    Reread::Missing => Err(err),
                    Reread::Unknown => Err(Error::Refused(COPY_NOT_KNOWN.into())),
                };
            }
        };
        match put {
            Put::Done { fetched, etag } => {
                let event = self
                    .store_written(to, &href, fetched, etag, body, key)
                    .await;
                Ok(EventTransfer::Copied {
                    event,
                    without_people: people,
                })
            }
            // Something at a new random address: never written over.
            Put::Changed(_) => Err(Error::Refused(NAME_TAKEN.into())),
            Put::Gone => Err(Error::NotFound {
                what: "calendar",
                id: to.id.0,
            }),
        }
    }

    /// Moves `e` (the whole item: a series with its changed days) to `to`.
    #[allow(clippy::too_many_lines)] // the checks, the record and each way
    async fn move_event(
        &self,
        e: WritableEvent,
        to: &WritableCalendar,
        revision: String,
    ) -> Result<EventTransfer> {
        if e.calendar.read_only {
            return Err(refused(NotEditable::ReadOnlyCalendar));
        }
        let Some(etag) = e.etag.clone() else {
            return Err(refused(NotEditable::NoVersion));
        };
        if etag != revision {
            return Ok(EventTransfer::Changed(Some(Box::new(
                self.editor_for(e, None).await?,
            ))));
        }
        let own = self.own_address(e.calendar.account).await?;
        let (raw, key, own_text) = (e.raw.clone(), e.event_key.clone(), own.clone());
        let (facts, people, named) = blocking(move || {
            edit::deletable(&raw, &key)?;
            let (summary, start, all_day, start_date) = edit::summary_of(&raw);
            let facts = DeletedEventFacts {
                summary,
                start,
                all_day,
                start_date,
            };
            Ok::<_, NotEditable>((
                facts,
                transfer::is_meeting(&raw, &own_text),
                transfer::names_people(&raw),
            ))
        })
        .await?
        .map_err(refused)?;
        let same = e.calendar.account == to.account && e.calendar.host == to.host;
        let plan = transfer::move_plan(same, people);
        if plan == MovePlan::NotAllowed {
            return Err(Error::Refused(
                if same {
                    MEETING_NOT_MOVED
                } else {
                    MEETING_OTHER_ACCOUNT
                }
                .into(),
            ));
        }
        // What the new calendar gets when the item is copied: as it is;
        // to another account without the account's own organizer line
        // (review M4: never someone else's invitation there).
        let body = if !same && named {
            let raw = e.raw.clone();
            blocking(move || transfer::without_organizer(&raw))
                .await?
                .map_err(refused)?
        } else {
            e.raw.clone()
        };
        let name = match transfer::resource_name(&e.href) {
            Some(name) => name,
            None => format!("{}.ics", crate::contacts::edit::new_uid()?),
        };
        let href = join(&to.href, &name);
        // Recorded before anything is sent (review M8).
        let started_at = unix_now();
        let way = if plan == MovePlan::CopyThenRemove {
            MoveWay::CopyThenRemove
        } else {
            MoveWay::ServerMove
        };
        let owner = self.owner.clone();
        let record = (
            e.calendar.account,
            e.calendar.host.clone(),
            e.calendar.id,
            e.href.clone(),
            etag.clone(),
            e.event_key.clone(),
            facts.summary.clone(),
            (to.account, to.host.clone(), to.id, href.clone()),
            body.clone(),
        );
        let t = self
            .db()
            .call(move |s| {
                let (account, host, from, from_href, from_etag, key, summary, target, sent) =
                    &record;
                s.start_transfer(
                    &owner,
                    &NewTransfer {
                        account: *account,
                        host,
                        from_calendar: *from,
                        from_href,
                        from_etag,
                        event_key: key,
                        summary,
                        to_account: target.0,
                        to_host: &target.1,
                        to_calendar: target.2,
                        to_href: &target.3,
                        sent,
                        way: way.as_str(),
                        boot: boot(),
                    },
                    started_at,
                )
            })
            .await?
            .ok_or(Error::NotFound {
                what: "event",
                id: e.id.0,
            })?;
        let m = Moving {
            e: &e,
            to,
            t,
            href,
            summary: facts.summary.clone(),
            started_at,
        };
        let answer = if plan == MovePlan::CopyThenRemove {
            self.copy_then_remove(&m, etag, &own, body).await
        } else {
            self.by_server(&m, plan, etag, facts, &own, body).await
        };
        // Only a half done move stays recorded.
        if !matches!(answer, Ok(EventTransfer::Half(_))) {
            self.end_transfer(&e.calendar, t).await;
        }
        answer
    }

    /// A move by the server's `MOVE` (`plan`), then, when the server does
    /// not move it and the plan allows, copy-check-remove.
    async fn by_server(
        &self,
        m: &Moving<'_>,
        plan: MovePlan,
        etag: String,
        facts: DeletedEventFacts,
        own: &str,
        body: Vec<u8>,
    ) -> Result<EventTransfer> {
        let e = m.e;
        let not_moved = || {
            if plan == MovePlan::ServerMoveOnly {
                Err(Error::Refused(MEETING_NOT_MOVED.into()))
            } else {
                Ok(())
            }
        };
        match self.server_move(m, etag.clone(), facts).await? {
            ServerMove::Answer(answer) => Ok(answer),
            ServerMove::Done { copy, fetched } => {
                self.moved_here(m, copy).await;
                let event = self
                    .store_written(
                        m.to,
                        &m.href,
                        fetched,
                        None,
                        e.raw.clone(),
                        e.event_key.clone(),
                    )
                    .await;
                Ok(EventTransfer::Moved {
                    event,
                    way: MoveWay::ServerMove,
                })
            }
            ServerMove::Precondition(read) => match read {
                // The original as it was: the name is taken there.
                Reread::Found(item) if item.etag.as_deref() == Some(etag.as_str()) => {
                    Err(Error::Refused(NAME_TAKEN.into()))
                }
                Reread::Found(item) => Ok(EventTransfer::Changed(
                    self.newer(
                        &e.calendar,
                        Some(item),
                        e.href_key.clone(),
                        e.event_key.clone(),
                        None,
                    )
                    .await?
                    .map(Box::new),
                )),
                Reread::Missing => {
                    self.forget_item(&e.calendar, &e.href_key).await?;
                    Ok(EventTransfer::Gone)
                }
                // Review L12: a read that failed is not "gone".
                Reread::Unknown => Err(Error::Refused(MOVE_NOT_READ.into())),
            },
            ServerMove::Refused(MoveRefusal::SignIn) => Err(crate::dav::sign_in_refused()),
            ServerMove::Refused(MoveRefusal::Forbidden) => {
                Err(Error::Refused(MOVE_FORBIDDEN.into()))
            }
            ServerMove::Refused(MoveRefusal::Redirect) => {
                Err(Error::Refused(MOVE_REDIRECTED.into()))
            }
            ServerMove::Refused(MoveRefusal::NotSupported(_)) => {
                not_moved()?;
                self.copy_then_remove(m, etag, own, body).await
            }
            ServerMove::Unsure { copy } => self.after_unsure(m, plan, etag, own, body, copy).await,
        }
    }

    /// A `MOVE` without an answer that says what happened (review M1): both
    /// calendars are read again before anything else is said or done.
    async fn after_unsure(
        &self,
        m: &Moving<'_>,
        plan: MovePlan,
        etag: String,
        own: &str,
        body: Vec<u8>,
        copy: i64,
    ) -> Result<EventTransfer> {
        let e = m.e;
        let source = self.reread_at(&e.calendar, &e.href).await;
        let target = self.reread_at(m.to, &m.href).await;
        let place = Place::of(found(&source), found(&target));
        match (source, target) {
            (Reread::Missing, Reread::Found(item)) => {
                self.moved_here(m, copy).await;
                let event = self
                    .store_written(
                        m.to,
                        &m.href,
                        Some(item),
                        None,
                        Vec::new(),
                        e.event_key.clone(),
                    )
                    .await;
                Ok(EventTransfer::Moved {
                    event,
                    way: MoveWay::ServerMove,
                })
            }
            (Reread::Found(item), Reread::Missing) => {
                self.drop_copy(&e.calendar, copy).await;
                if item.etag.as_deref() != Some(etag.as_str()) {
                    return Ok(EventTransfer::Changed(
                        self.newer(
                            &e.calendar,
                            Some(item),
                            e.href_key.clone(),
                            e.event_key.clone(),
                            None,
                        )
                        .await?
                        .map(Box::new),
                    ));
                }
                // Still there and not moved: the fallback may start (never for
                // a meeting).
                if plan == MovePlan::ServerMoveOnly {
                    return Err(Error::Refused(MEETING_NOT_MOVED.into()));
                }
                self.copy_then_remove(m, etag, own, body).await
            }
            (Reread::Found(_), Reread::Found(item)) => {
                // The original is there: its copy is not needed.
                self.drop_copy(&e.calendar, copy).await;
                let event = self
                    .store_written(
                        m.to,
                        &m.href,
                        Some(item),
                        None,
                        Vec::new(),
                        e.event_key.clone(),
                    )
                    .await;
                self.half(m, HalfDone::MoveUnanswered, place, event, None, false)
                    .await
            }
            _ => {
                self.half(m, HalfDone::MoveUnanswered, place, None, Some(copy), false)
                    .await
            }
        }
    }

    /// The move is confirmed: the original is forgotten here and its copy
    /// under Recently Deleted dropped (review H1).
    async fn moved_here(&self, m: &Moving<'_>, copy: i64) {
        let e = m.e;
        if let Err(err) = self.forget_item(&e.calendar, &e.href_key).await {
            tracing::info!(
                owner = %self.owner,
                account = %e.calendar.account,
                error = %err,
                "a moved event is still stored in its old calendar here"
            );
        }
        self.drop_copy(&e.calendar, copy).await;
    }

    /// The calendar server's `MOVE` of `e` to `to`, a copy kept under
    /// Recently Deleted first (hidden while the move runs).
    async fn server_move(
        &self,
        m: &Moving<'_>,
        etag: String,
        facts: DeletedEventFacts,
    ) -> Result<ServerMove> {
        let (e, to) = (m.e, m.to);
        let cal = e.calendar.clone();
        self.in_session(cal.account, &cal.host, async |session: &mut DavSession| {
            let from = session.endpoint().url(&e.href)?;
            let dest = session.endpoint().url(&m.href)?;
            // The copy first: no copy, no move.
            let owner = self.owner.clone();
            let copy_of = e.clone();
            let (account, t) = (cal.account, m.t);
            let at = unix_now();
            let kept = self
                .db()
                .call(move |s| {
                    let kept = s.keep_deleted_event(&owner, &copy_of, &facts, at)?;
                    if let KeptCopy::Kept(copy) = kept {
                        s.set_transfer_copy(account, t, Some(copy))?;
                    }
                    Ok(kept)
                })
                .await?;
            let KeptCopy::Kept(copy) = kept else {
                return Ok(ServerMove::Answer(EventTransfer::CopyNotKept));
            };
            let outcome = match session.move_item(from, dest, etag).await {
                Ok(outcome) => outcome,
                Err(err) => {
                    tracing::info!(
                        owner = %self.owner,
                        account = %cal.account,
                        error = %err,
                        "moving an event got no answer; both calendars are read again"
                    );
                    return Ok(ServerMove::Unsure { copy });
                }
            };
            Ok(match outcome {
                MoveOutcome::Moved => ServerMove::Done {
                    copy,
                    fetched: fetch_one(session, &to.href, &m.href).await,
                },
                MoveOutcome::Precondition => {
                    self.drop_copy(&cal, copy).await;
                    ServerMove::Precondition(reread(session, &cal.href, &e.href).await)
                }
                MoveOutcome::Refused(why) => {
                    tracing::info!(
                        owner = %self.owner,
                        account = %cal.account,
                        refusal = ?why,
                        "the calendar server did not move an event"
                    );
                    self.drop_copy(&cal, copy).await;
                    ServerMove::Refused(why)
                }
                MoveOutcome::NotFound | MoveOutcome::Unknown(_) => {
                    tracing::info!(
                        owner = %self.owner,
                        account = %cal.account,
                        outcome = ?outcome,
                        "a move's answer does not say whether it moved"
                    );
                    ServerMove::Unsure { copy }
                }
            })
        })
        .await
    }

    /// Copies `e` to `to` as it is (its identity kept; `body`, see
    /// [`Self::move_event`]), reads the copy back and compares it with what
    /// was sent, and only then removes the original as a delete does (a
    /// copy under Recently Deleted first, dropped once it is removed). Only
    /// for events without people.
    #[allow(clippy::too_many_lines)] // every step and each of its answers
    async fn copy_then_remove(
        &self,
        m: &Moving<'_>,
        etag: String,
        own: &str,
        body: Vec<u8>,
    ) -> Result<EventTransfer> {
        let (e, to) = (m.e, m.to);
        let key = e.event_key.clone();
        let put = self
            .put_item(to, &m.href, body.clone(), Condition::IfNoneMatchAny)
            .await;
        let (fetched, put_etag) = match put {
            Ok(Put::Done { fetched, etag }) => (fetched, etag),
            Ok(Put::Changed(_)) => return Err(Error::Refused(NAME_TAKEN.into())),
            Ok(Put::Gone) => {
                return Err(Error::NotFound {
                    what: "calendar",
                    id: to.id.0,
                })
            }
            // No answer: the new calendar is read before anything is said
            // (review M3). The original was not touched.
            Err(err) => {
                return match self.reread_at(to, &m.href).await {
                    Reread::Missing => Err(err),
                    Reread::Found(item) => {
                        let event = self
                            .store_written(to, &m.href, Some(item), None, body, key)
                            .await;
                        self.half(m, HalfDone::CopyUnanswered, Place::Both, event, None, false)
                            .await
                    }
                    Reread::Unknown => {
                        self.half(
                            m,
                            HalfDone::CopyUnanswered,
                            Place::Unknown,
                            None,
                            None,
                            false,
                        )
                        .await
                    }
                };
            }
        };
        // The check: the copy read back is what was sent (review M2).
        let checked = match &fetched {
            Some(item) => {
                let (sent, got) = (body.clone(), item.body.clone());
                Some(blocking(move || transfer::same_copy(&sent, &got)).await?)
            }
            None => None,
        };
        let event = self
            .store_written(to, &m.href, fetched, put_etag, body, key)
            .await;
        match checked {
            None => {
                return self
                    .half(m, HalfDone::NotChecked, Place::Both, event, None, false)
                    .await
            }
            Some(false) => {
                return self
                    .half(m, HalfDone::CopyDiffers, Place::Both, event, None, false)
                    .await
            }
            Some(true) => {}
        }
        let removed = self
            .delete_whole(e.clone(), etag, own, WholeDelete::told(None))
            .await;
        match removed {
            Ok(EventDelete::Deleted { copy, .. } | EventDelete::Gone { copy, .. }) => {
                if let Some(copy) = copy {
                    self.drop_copy(&e.calendar, copy).await;
                }
                Ok(EventTransfer::Moved {
                    event,
                    way: MoveWay::CopyThenRemove,
                })
            }
            Ok(EventDelete::Changed(_)) => {
                self.half(
                    m,
                    HalfDone::OriginalChanged,
                    Place::Both,
                    event,
                    None,
                    false,
                )
                .await
            }
            Ok(EventDelete::CopyNotKept) => {
                self.half(m, HalfDone::NotRemoved, Place::Both, event, None, true)
                    .await
            }
            Ok(EventDelete::Unavailable { copy, .. }) => {
                // The old calendar says whether the removal happened.
                match self.reread_at(&e.calendar, &e.href).await {
                    Reread::Missing => {
                        if let Err(err) = self.forget_item(&e.calendar, &e.href_key).await {
                            tracing::info!(
                                owner = %self.owner,
                                error = %err,
                                "a moved event is still stored in its old calendar here"
                            );
                        }
                        if let Some(copy) = copy {
                            self.drop_copy(&e.calendar, copy).await;
                        }
                        Ok(EventTransfer::Moved {
                            event,
                            way: MoveWay::CopyThenRemove,
                        })
                    }
                    Reread::Found(item) => {
                        if let Some(copy) = copy {
                            self.drop_copy(&e.calendar, copy).await;
                        }
                        let same = item.etag.as_deref() == e.etag.as_deref();
                        self.half(
                            m,
                            HalfDone::RemovalUnanswered,
                            Place::Both,
                            event,
                            None,
                            same,
                        )
                        .await
                    }
                    Reread::Unknown => {
                        self.half(
                            m,
                            HalfDone::RemovalUnanswered,
                            Place::Unknown,
                            event,
                            copy,
                            false,
                        )
                        .await
                    }
                }
            }
            Err(err) => {
                tracing::info!(
                    owner = %self.owner,
                    error = %err,
                    "a moved event's original could not be removed"
                );
                let place = Place::of(
                    found(&self.reread_at(&e.calendar, &e.href).await),
                    Some(true),
                );
                if place == Place::TargetOnly {
                    return Ok(EventTransfer::Moved {
                        event,
                        way: MoveWay::CopyThenRemove,
                    });
                }
                self.half(m, HalfDone::NotRemoved, place, event, None, false)
                    .await
            }
        }
    }

    /// [`OwnerHandle::open_calendar_transfers`](crate::OwnerHandle::open_calendar_transfers).
    pub(crate) async fn open_calendar_transfers(&self) -> Result<Vec<OpenTransfer>> {
        let visible = self.visible().await?;
        let owner = self.owner.clone();
        let now = unix_now();
        let rows = self
            .db()
            .call(move |s| s.open_transfers(&owner, &visible, boot(), now))
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            // Stopped between its steps in an earlier run: half done now
            // (its copy under Recently Deleted shows again).
            let why = if row.state == "running" {
                let (account, id) = (row.account, row.id);
                self.db()
                    .call(move |s| s.set_transfer_half(account, id, HalfDone::Interrupted.as_str()))
                    .await?;
                HalfDone::Interrupted
            } else {
                HalfDone::parse(&row.reason)
            };
            out.push(self.inspect(&row, why).await);
        }
        Ok(out)
    }

    /// Recorded move `row` as it is now: both calendars read again.
    async fn inspect(&self, row: &TransferRow, why: HalfDone) -> OpenTransfer {
        if let Some(at) = transfer::split_of(&row.way) {
            return self.inspect_split(row, why, at).await;
        }
        let from = self.writable_cal(row.from_calendar).await.ok();
        let to = self
            .writable_cal(row.to_calendar)
            .await
            .ok()
            .filter(|c| c.account == row.to_account && c.host == row.to_host);
        let source = match &from {
            Some(cal) => self.reread_at(cal, &row.from_href).await,
            None => Reread::Unknown,
        };
        let target = match &to {
            Some(cal) => self.reread_at(cal, &row.to_href).await,
            None => Reread::Unknown,
        };
        let place = Place::of(found(&source), found(&target));
        let unchanged = matches!(&source, Reread::Found(item)
            if item.etag.as_deref() == Some(row.from_etag.as_str()));
        let same = match &target {
            Reread::Found(item) => {
                let (sent, got) = (row.sent.clone(), item.body.clone());
                blocking(move || transfer::same_copy(&sent, &got))
                    .await
                    .unwrap_or(false)
            }
            _ => false,
        };
        let event = match (&to, target) {
            (Some(cal), Reread::Found(item)) => {
                self.store_written(
                    cal,
                    &row.to_href,
                    Some(item),
                    None,
                    Vec::new(),
                    row.event_key.clone(),
                )
                .await
            }
            _ => None,
        };
        let original = match (&from, &source) {
            (Some(cal), Reread::Found(_) | Reread::Unknown) => {
                self.event_here(cal.id, &row.from_href, row.event_key.clone())
                    .await
            }
            _ => None,
        };
        OpenTransfer {
            id: row.id,
            account: row.account,
            from_calendar: row.from_calendar,
            to_calendar: row.to_calendar,
            summary: row.summary.clone(),
            why,
            place,
            original,
            event,
            can_remove: place == Place::Both && unchanged && same && original.is_some(),
            copy: row.deleted_copy,
            started_at: row.started_at,
            split_at: None,
        }
    }

    /// The recorded move `id` of the owner, in the accounts the scope sees.
    async fn transfer_row(&self, id: i64) -> Result<TransferRow> {
        let visible = self.visible().await?;
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.transfer_row(&owner, &visible, id))
            .await?
            .ok_or(Error::NotFound {
                what: "calendar move",
                id,
            })
    }

    /// Forgets move `row`; its copy under Recently Deleted is dropped when
    /// `drop_copy` (the original is still there, or the move is done).
    async fn close_transfer(&self, row: &TransferRow, drop_copy: bool) -> Result<()> {
        let (account, id, copy) = (row.account, row.id, row.deleted_copy);
        self.db()
            .call(move |s| {
                if let (true, Some(copy)) = (drop_copy, copy) {
                    s.remove_deleted_event(account, copy)?;
                }
                s.end_transfer(account, id)
            })
            .await
    }

    /// [`OwnerHandle::resolve_calendar_transfer`](crate::OwnerHandle::resolve_calendar_transfer).
    pub(crate) async fn resolve_calendar_transfer(
        &self,
        id: i64,
        choice: TransferChoice,
    ) -> Result<TransferResolved> {
        let row = self.transfer_row(id).await?;
        if row.state == "running" && row.boot == boot() {
            return Err(Error::Busy("This move is still running".into()));
        }
        let why = HalfDone::parse(&row.reason);
        let now = self.inspect(&row, why).await;
        if let Some(at) = transfer::split_of(&row.way) {
            return self.resolve_split(&row, why, now, at, choice).await;
        }
        match choice {
            TransferChoice::Check => Ok(match now.place {
                Place::TargetOnly => {
                    if let Ok(from) = self.writable_cal(row.from_calendar).await {
                        let _ = self.forget_item(&from, &path_key(&row.from_href)).await;
                    }
                    self.close_transfer(&row, true).await?;
                    TransferResolved::Moved {
                        account: row.account,
                        calendar: row.from_calendar,
                    }
                }
                Place::SourceOnly => {
                    self.close_transfer(&row, true).await?;
                    TransferResolved::Closed
                }
                _ => TransferResolved::Open(Box::new(now)),
            }),
            TransferChoice::KeepBoth => {
                // The copy under Recently Deleted goes only when the
                // original is known to be there; otherwise it stays, and
                // the move stays recorded (not shown) so Put Back still
                // looks in the other calendar first.
                if matches!(now.place, Place::Both | Place::SourceOnly)
                    || row.deleted_copy.is_none()
                {
                    self.close_transfer(&row, true).await?;
                } else {
                    let (account, id) = (row.account, row.id);
                    self.db()
                        .call(move |s| s.set_transfer_kept(account, id))
                        .await?;
                }
                Ok(TransferResolved::Closed)
            }
            TransferChoice::RemoveOriginal => {
                let (true, Some(original)) = (now.can_remove, now.original) else {
                    return Ok(TransferResolved::Open(Box::new(now)));
                };
                let e = self.writable_event(original).await?;
                let own = self.own_address(e.calendar.account).await?;
                // Only the version that was copied (If-Match).
                let removed = self
                    .delete_whole(
                        e.clone(),
                        row.from_etag.clone(),
                        &own,
                        WholeDelete::told(None),
                    )
                    .await?;
                match removed {
                    EventDelete::Deleted { copy, .. } | EventDelete::Gone { copy, .. } => {
                        if let Some(copy) = copy {
                            self.drop_copy(&e.calendar, copy).await;
                        }
                        self.close_transfer(&row, true).await?;
                        Ok(TransferResolved::Moved {
                            account: row.account,
                            calendar: row.from_calendar,
                        })
                    }
                    EventDelete::Unavailable { copy, .. } => {
                        if let Some(copy) = copy {
                            let (account, id) = (row.account, row.id);
                            self.db()
                                .call(move |s| s.set_transfer_copy(account, id, Some(copy)))
                                .await?;
                        }
                        let row = self.transfer_row(id).await?;
                        let now = self.inspect(&row, why).await;
                        if now.place == Place::TargetOnly {
                            self.close_transfer(&row, true).await?;
                            return Ok(TransferResolved::Moved {
                                account: row.account,
                                calendar: row.from_calendar,
                            });
                        }
                        Ok(TransferResolved::Open(Box::new(now)))
                    }
                    EventDelete::Changed(_) | EventDelete::CopyNotKept => {
                        let mut now = self.inspect(&row, why).await;
                        now.can_remove = false;
                        Ok(TransferResolved::Open(Box::new(now)))
                    }
                }
            }
        }
    }

    /// Records a move of `event` to `calendar` as an earlier run of the
    /// program left it, stopped right after its copy was written (tests).
    #[cfg(test)]
    pub(crate) async fn record_interrupted_move_for_tests(
        &self,
        event: CalendarEventId,
        calendar: DavCollectionId,
    ) -> Result<i64> {
        let e = self.writable_event(event).await?;
        let to = self.writable_cal(calendar).await?;
        let href = join(
            &to.href,
            &transfer::resource_name(&e.href).unwrap_or_default(),
        );
        let owner = self.owner.clone();
        self.db()
            .call(move |s| {
                s.start_transfer(
                    &owner,
                    &NewTransfer {
                        account: e.calendar.account,
                        host: &e.calendar.host,
                        from_calendar: e.calendar.id,
                        from_href: &e.href,
                        from_etag: e.etag.as_deref().unwrap_or_default(),
                        event_key: &e.event_key,
                        summary: "",
                        to_account: to.account,
                        to_host: &to.host,
                        to_calendar: to.id,
                        to_href: &href,
                        sent: &e.raw,
                        way: MoveWay::CopyThenRemove.as_str(),
                        boot: "an-earlier-run",
                    },
                    unix_now(),
                )
            })
            .await
            .map(Option::unwrap_or_default)
    }

    /// Whether the event of Recently Deleted copy `copy` (of `account`)
    /// reached the other calendar of the move that kept it (review H1: Put
    /// Back never makes the same event twice). `Some(true)`: it is there;
    /// `None`: not known; `Some(false)` also when no move kept it.
    pub(super) async fn moved_copy_arrived(
        &self,
        account: crate::model::AccountId,
        copy: i64,
    ) -> Result<Option<bool>> {
        let row = self
            .db()
            .read(move |s| s.transfer_of_copy(account, copy))
            .await?;
        let Some(row) = row else {
            return Ok(Some(false));
        };
        // A split keeps a copy of the series as it was: putting it back
        // would make it twice while that series is still in its calendar.
        let (calendar, href) = if transfer::split_of(&row.way).is_some() {
            (row.from_calendar, &row.from_href)
        } else {
            (row.to_calendar, &row.to_href)
        };
        let Ok(cal) = self.writable_cal(calendar).await else {
            return Ok(None);
        };
        Ok(found(&self.reread_at(&cal, href).await))
    }
}

#[path = "calendar_split.rs"]
mod split;
