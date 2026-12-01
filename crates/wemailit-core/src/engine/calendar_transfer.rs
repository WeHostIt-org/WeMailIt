//! Moving and copying an event to another calendar of the owner
//! (calendar-next.html, decisions 5 to 7; the rules are in
//! [`crate::calendar::transfer`]).
//!
//! - **Ids first**, as every calendar change: the event and the calendar
//!   are looked up within the owner and the accounts the scope sees; a
//!   foreign id is "not found".
//! - **Only into writable calendars**; only out of writable ones for a
//!   move (a read-only event can be copied).
//! - **Nothing is lost.** A server `MOVE` keeps a copy of the event under
//!   Recently Deleted first; copy-check-remove puts the copy in the new
//!   calendar, reads it back, and only then removes the original as a delete
//!   does (a copy under Recently Deleted first). When a step fails the
//!   answer says which copy is where ([`EventTransfer::Half`]).
//! - **Never over a newer version, never over something there.** The move
//!   and the delete carry `If-Match` with the version read; a copy and a
//!   `MOVE` never write over an item already at their address.
//! - **Nobody is told.** A move changes nothing of the event for the people
//!   in it (a meeting moves only by `MOVE` within one account); a copy has
//!   no people.

use super::calendar_write::{blocking, fetch_one, refused, Put, WholeDelete};
use super::contacts::unix_now;
use super::Scope;
use crate::calendar::edit::{self, NotEditable};
use crate::calendar::transfer::{self, EventTransfer, HalfDone, MovePlan, MoveWay, TransferMode};
use crate::calendar::write::EventDelete;
use crate::dav::client::{Condition, DavSession, MoveOutcome};
use crate::dav::path_key;
use crate::dav::sync::Fetched;
use crate::error::{Error, Result};
use crate::model::{CalendarEventId, DavCollectionId};
use crate::store::{DeletedEventFacts, KeptCopy, WritableCalendar, WritableEvent};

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

/// `name` in the calendar at `calendar`.
fn join(calendar: &str, name: &str) -> String {
    if calendar.ends_with('/') {
        format!("{calendar}{name}")
    } else {
        format!("{calendar}/{name}")
    }
}

/// Whether the event `key` of `raw` is a meeting to the account `own`:
/// people invited by it, or someone else's (unreadable counts as one).
fn is_meeting(raw: &[u8], key: &str, own: &str) -> bool {
    edit::meeting_of(raw, key, own).is_none_or(|m| m.invited || m.attendees > 0)
}

/// How the server's `MOVE` ended.
enum ServerMove {
    Done {
        copy: i64,
        fetched: Option<Fetched>,
        href: String,
    },
    /// `412`: changed on the server, or the name is taken; the original as
    /// it is there now.
    Precondition(Option<Fetched>),
    Gone,
    /// The server does not move it (its copy under Recently Deleted
    /// dropped again: nothing happened).
    NotDone,
    /// Ended before or without an answer.
    Answer(EventTransfer),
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
    async fn store_written(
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
        let owner = self.owner.clone();
        let (cal_id, href_key) = (cal.id, path_key(href));
        self.db()
            .read(move |s| s.calendar_event_by_key(&owner, cal_id, &href_key, &key))
            .await
            .ok()
            .flatten()
    }

    /// A copy of `e` as a new event of `to` (decision 7).
    async fn copy_event(&self, e: WritableEvent, to: &WritableCalendar) -> Result<EventTransfer> {
        let own = self.own_address(e.calendar.account).await?;
        let (raw, key, own_text) = (e.raw.clone(), e.event_key.clone(), own.clone());
        let people = blocking(move || is_meeting(&raw, &key, &own_text)).await?;
        let now = unix_now();
        // Someone else's (read-only, shared) or a meeting: the copy says
        // where it came from.
        let note = (people || e.calendar.read_only || e.calendar.shared).then(|| {
            transfer::origin_note(
                &e.calendar.name,
                &own,
                &crate::calendar::time::date_text(now.div_euclid(86_400)),
            )
        });
        let uid = crate::contacts::edit::new_uid()?;
        let (raw, item_uid) = (e.raw.clone(), uid.clone());
        let body = blocking(move || transfer::copy_as_own(&raw, &item_uid, now, note.as_deref()))
            .await?
            .map_err(refused)?;
        let href = super::calendar_write::member_href(&to.href, &uid);
        let put = self
            .put_item(to, &href, body.clone(), Condition::IfNoneMatchAny)
            .await?;
        match put {
            Put::Done { fetched, etag } => {
                let key = crate::calendar::event::event_key(Some(&uid), None);
                let event = self
                    .store_written(to, &href, fetched, etag, body, key)
                    .await;
                Ok(EventTransfer::Copied {
                    event,
                    without_people: people,
                })
            }
            // Something at a new random address: never written over.
            Put::Changed(_) => Err(Error::Busy(
                "Copying the event did not work; try again".into(),
            )),
            Put::Gone => Err(Error::NotFound {
                what: "calendar",
                id: to.id.0,
            }),
        }
    }

    /// Moves `e` (the whole item: a series with its changed days) to `to`.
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
        let (facts, people) = blocking(move || {
            edit::deletable(&raw, &key)?;
            let (summary, start, all_day, start_date) = edit::summary_of(&raw);
            let facts = DeletedEventFacts {
                summary,
                start,
                all_day,
                start_date,
            };
            Ok::<_, NotEditable>((facts, is_meeting(&raw, &key, &own_text)))
        })
        .await?
        .map_err(refused)?;
        let same = e.calendar.account == to.account && e.calendar.host == to.host;
        let plan = transfer::move_plan(same, people);
        match plan {
            MovePlan::NotAllowed => Err(Error::Refused(
                if same {
                    MEETING_NOT_MOVED
                } else {
                    MEETING_OTHER_ACCOUNT
                }
                .into(),
            )),
            MovePlan::CopyThenRemove => self.copy_then_remove(e, to, etag, &own).await,
            MovePlan::ServerMoveThenCopy | MovePlan::ServerMoveOnly => {
                match self.server_move(&e, to, etag.clone(), facts).await? {
                    ServerMove::Answer(answer) => Ok(answer),
                    ServerMove::Done {
                        copy,
                        fetched,
                        href,
                    } => {
                        if let Err(err) = self.forget_item(&e.calendar, &e.href_key).await {
                            tracing::info!(
                                owner = %self.owner,
                                account = %e.calendar.account,
                                error = %err,
                                "a moved event is still stored in its old calendar here"
                            );
                        }
                        let event = self
                            .store_written(to, &href, fetched, None, e.raw.clone(), e.event_key)
                            .await;
                        Ok(EventTransfer::Moved {
                            event,
                            way: MoveWay::ServerMove,
                            copy: Some(copy),
                        })
                    }
                    ServerMove::Precondition(fetched) => match fetched {
                        // The original as it was: the name is taken there.
                        Some(item) if item.etag.as_deref() == Some(etag.as_str()) => {
                            Err(Error::Refused(NAME_TAKEN.into()))
                        }
                        Some(item) => Ok(EventTransfer::Changed(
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
                        None => {
                            self.forget_item(&e.calendar, &e.href_key).await?;
                            Ok(EventTransfer::Gone)
                        }
                    },
                    ServerMove::Gone => {
                        self.forget_item(&e.calendar, &e.href_key).await?;
                        Ok(EventTransfer::Gone)
                    }
                    ServerMove::NotDone if plan == MovePlan::ServerMoveOnly => {
                        Err(Error::Refused(MEETING_NOT_MOVED.into()))
                    }
                    ServerMove::NotDone => self.copy_then_remove(e, to, etag, &own).await,
                }
            }
        }
    }

    /// The calendar server's `MOVE` of `e` to `to`, a copy kept under
    /// Recently Deleted first.
    async fn server_move(
        &self,
        e: &WritableEvent,
        to: &WritableCalendar,
        etag: String,
        facts: DeletedEventFacts,
    ) -> Result<ServerMove> {
        let name = match transfer::resource_name(&e.href) {
            Some(name) => name,
            None => format!("{}.ics", crate::contacts::edit::new_uid()?),
        };
        let dest_href = join(&to.href, &name);
        let cal = e.calendar.clone();
        self.in_session(cal.account, &cal.host, async |session: &mut DavSession| {
            let from = session.endpoint().url(&e.href)?;
            let dest = session.endpoint().url(&dest_href)?;
            // The copy first: no copy, no move.
            let owner = self.owner.clone();
            let copy_of = e.clone();
            let at = unix_now();
            let kept = self
                .db()
                .call(move |s| s.keep_deleted_event(&owner, &copy_of, &facts, at))
                .await?;
            let KeptCopy::Kept(copy) = kept else {
                return Ok(ServerMove::Answer(EventTransfer::CopyNotKept));
            };
            let drop_copy = async || {
                let account = cal.account;
                self.db()
                    .call(move |s| s.remove_deleted_event(account, copy))
                    .await
            };
            let outcome = match session.move_item(from, dest, etag).await {
                Ok(outcome) => outcome,
                Err(err) => {
                    tracing::info!(
                        owner = %self.owner,
                        account = %cal.account,
                        error = %err,
                        "moving an event got no answer; its copy is kept"
                    );
                    return Ok(ServerMove::Answer(EventTransfer::Unavailable {
                        copy: Some(copy),
                    }));
                }
            };
            Ok(match outcome {
                MoveOutcome::Done => ServerMove::Done {
                    copy,
                    fetched: fetch_one(session, &to.href, &dest_href).await,
                    href: dest_href.clone(),
                },
                MoveOutcome::Precondition => {
                    drop_copy().await?;
                    ServerMove::Precondition(fetch_one(session, &cal.href, &e.href).await)
                }
                // Gone from the server already: the copy kept is the
                // only one left, so it stays.
                MoveOutcome::Gone => ServerMove::Gone,
                MoveOutcome::NotDone(status) => {
                    tracing::info!(
                        owner = %self.owner,
                        account = %cal.account,
                        status,
                        "the calendar server did not move an event"
                    );
                    drop_copy().await?;
                    ServerMove::NotDone
                }
            })
        })
        .await
    }

    /// Copies `e` to `to` as it is (its identity kept), reads the copy
    /// back, and only then removes the original as a delete does (a copy
    /// under Recently Deleted first). Only for events without people.
    async fn copy_then_remove(
        &self,
        e: WritableEvent,
        to: &WritableCalendar,
        etag: String,
        own: &str,
    ) -> Result<EventTransfer> {
        let name = match transfer::resource_name(&e.href) {
            Some(name) => name,
            None => format!("{}.ics", crate::contacts::edit::new_uid()?),
        };
        let href = join(&to.href, &name);
        let put = self
            .put_item(to, &href, e.raw.clone(), Condition::IfNoneMatchAny)
            .await?;
        let (fetched, put_etag) = match put {
            Put::Done { fetched, etag } => (fetched, etag),
            Put::Changed(_) => return Err(Error::Refused(NAME_TAKEN.into())),
            Put::Gone => {
                return Err(Error::NotFound {
                    what: "calendar",
                    id: to.id.0,
                })
            }
        };
        // The check: the copy reads back from the server with the event.
        let checked = match &fetched {
            Some(item) => {
                let (body, key) = (item.body.clone(), e.event_key.clone());
                blocking(move || edit::holds_event(&body, &key))
                    .await?
                    .unwrap_or(false)
            }
            None => false,
        };
        let event = self
            .store_written(
                to,
                &href,
                fetched,
                put_etag,
                e.raw.clone(),
                e.event_key.clone(),
            )
            .await;
        let original = e.id;
        if !checked {
            return Ok(EventTransfer::Half {
                event,
                original,
                why: HalfDone::NotChecked,
                copy: None,
            });
        }
        let removed = self
            .delete_whole(e, etag, own, WholeDelete::told(None))
            .await;
        Ok(match removed {
            Ok(EventDelete::Deleted { copy, .. } | EventDelete::Gone { copy, .. }) => {
                EventTransfer::Moved {
                    event,
                    way: MoveWay::CopyThenRemove,
                    copy,
                }
            }
            Ok(EventDelete::Changed(_)) => EventTransfer::Half {
                event,
                original,
                why: HalfDone::OriginalChanged,
                copy: None,
            },
            Ok(EventDelete::Unavailable { copy, .. }) => EventTransfer::Half {
                event,
                original,
                why: HalfDone::RemovalUnanswered,
                copy,
            },
            Ok(EventDelete::CopyNotKept) => EventTransfer::Half {
                event,
                original,
                why: HalfDone::NotRemoved,
                copy: None,
            },
            Err(err) => {
                tracing::info!(
                    owner = %self.owner,
                    error = %err,
                    "a moved event's original could not be removed; both are kept"
                );
                EventTransfer::Half {
                    event,
                    original,
                    why: HalfDone::NotRemoved,
                    copy: None,
                }
            }
        })
    }
}
