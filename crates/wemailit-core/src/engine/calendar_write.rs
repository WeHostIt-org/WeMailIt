//! The calendar changes of an owner's scope (Calendar round two): new,
//! changed and deleted events, one occurrence or the series, Recently
//! Deleted, Settings → Calendar and reminders ([`crate::calendar::edit`],
//! [`crate::calendar::write`]).
//!
//! As for contacts (`contacts_write`):
//!
//! - **Ids first.** Every id is looked up within the owner and the accounts
//!   the scope sees before anything else; a foreign id and a missing one are
//!   the same "not found".
//! - **Only writable calendars.** Read-only is the stored calendar's (from
//!   the server's privileges), never the caller's word.
//! - **Never over a newer version.** A change and a delete are sent with
//!   `If-Match` and the stored `ETag` (which must be the version the caller
//!   read), a new event with `If-None-Match: *`; a `412` writes nothing and
//!   the newer version is fetched, stored and answered. After every write
//!   the item is fetched again (a `PUT` answer without an `ETag` is normal,
//!   SOGo sends none).
//! - **What the event has is the stored item's.** The editor's starting
//!   values are read from the stored item each time; the caller's `base`
//!   is only compared with them.
//! - **No copy, no delete.** A whole event is kept under Recently Deleted
//!   before the server is asked to delete it. One occurrence is a change of
//!   the series (`EXDATE`); a day changed on its own (its own time, place,
//!   notes) is first kept under Recently Deleted as an event of its own, so
//!   nothing is ever deleted for good.
//! - Text work runs off the runtime under `catch_unwind`.

use std::collections::{HashMap, HashSet};

use super::calendar::{viewer_zone, RangeTurn};
use super::contacts::unix_now;
use super::Scope;
use crate::calendar::edit::{self, Applied, EditScope, EventFields, NotEditable, Repeat};
use crate::calendar::event::{occurrences, occurrences_within, Indexed, MAX_ALARM_OFFSET};
use crate::calendar::meeting::{over_sending_limits, SendGate};
use crate::calendar::rrule::{Budget, RANGE_WORK};
use crate::calendar::write::{
    CalendarSettings, DeletedEvent, EventDelete, EventEditor, EventRestoreOutcome,
    EventRestoreResult, EventTarget, EventWrite, Reminder, ReminderAction, MAX_EVENT_ITEM_BYTES,
    MAX_REMINDERS, MAX_REMINDER_WINDOW, MAX_RESTORE_EVENTS, MAX_SNOOZE,
};
use crate::calendar::PartStat;
use crate::calendar::{MAX_RANGE_BYTES, MAX_RANGE_EVENTS};
use crate::contacts::edit::FieldProblem;
use crate::dav::client::{Condition, DavSession, WriteOutcome};
use crate::dav::sync::{self, Fetched};
use crate::dav::{path_key, DavKind};
use crate::error::{Error, Result};
use crate::model::{CalendarEventId, DavCollectionId};
use crate::store::{
    DeletedEventFacts, DeletedMeeting, ItemIndex, KeptCopy, NewItem, ReminderState,
    WritableCalendar, WritableEvent,
};

/// The content type of an item written.
const ICALENDAR: &str = "text/calendar; charset=utf-8";

pub(super) fn refused(why: NotEditable) -> Error {
    Error::Refused(why.reason().to_owned())
}

pub(super) fn event_not_found(id: CalendarEventId) -> Error {
    Error::NotFound {
        what: "event",
        id: id.0,
    }
}

fn calendar_not_found(id: DavCollectionId) -> Error {
    Error::NotFound {
        what: "calendar",
        id: id.0,
    }
}

/// Runs `f` on the blocking pool; a panic in it is an internal error.
pub(super) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(move || std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)))
        .await
        .map_err(|_| Error::Internal("writing an event stopped".into()))?
        .map_err(|_| Error::Internal("writing an event failed".into()))
}

/// What a `PUT` of an item did.
pub(super) enum Put {
    Done {
        fetched: Option<Fetched>,
        etag: Option<String>,
    },
    Changed(Option<Fetched>),
    Gone,
}

/// Fetches the item at `href` of calendar `calendar_href` (only that very
/// item).
pub(super) async fn fetch_one(
    session: &mut DavSession,
    calendar_href: &str,
    href: &str,
) -> Option<Fetched> {
    let key = path_key(href);
    sync::fetch(
        session,
        DavKind::Calendar,
        calendar_href,
        &[href.to_owned()],
    )
    .await
    .ok()
    .and_then(|batch| {
        batch
            .items
            .into_iter()
            .find(|item| path_key(&item.href) == key)
    })
}

/// What reading one item again showed.
#[derive(Debug)]
pub(super) enum Reread {
    /// It is there (as now).
    Found(Fetched),
    /// The server says it is not there.
    Missing,
    /// Not known: no answer, or an answer that does not say.
    Unknown,
}

/// Reads the item at `href` of calendar `calendar_href` again, telling a
/// missing item from a read that failed (review L12, M1).
pub(super) async fn reread(session: &mut DavSession, calendar_href: &str, href: &str) -> Reread {
    let key = path_key(href);
    match sync::fetch(
        session,
        DavKind::Calendar,
        calendar_href,
        &[href.to_owned()],
    )
    .await
    {
        Ok(batch) => {
            if let Some(item) = batch.items.into_iter().find(|i| path_key(&i.href) == key) {
                Reread::Found(item)
            } else if batch.gone.iter().any(|g| path_key(g) == key || *g == key) {
                Reread::Missing
            } else {
                Reread::Unknown
            }
        }
        Err(_) => Reread::Unknown,
    }
}

/// The path of a new item named `uid` in the calendar at `calendar`.
pub(super) fn member_href(calendar: &str, uid: &str) -> String {
    if calendar.ends_with('/') {
        format!("{calendar}{uid}.ics")
    } else {
        format!("{calendar}/{uid}.ics")
    }
}

/// Whether `occurrence` (frame seconds) is one of the event's (index row
/// `data`), and its start instant. Rule expansion: run it with
/// [`blocking`].
fn occurrence_start(data: &str, occurrence: i64) -> Option<i64> {
    let ev: Indexed = serde_json::from_str(data).ok()?;
    let length = ev
        .dur_days
        .saturating_mul(86_400)
        .saturating_add(ev.dur_secs);
    let from = occurrence
        .saturating_sub(3 * 86_400)
        .saturating_sub(length.max(0));
    let to = occurrence.saturating_add(3 * 86_400);
    let (occs, _) = occurrences(&ev, from, to, &jiff::tz::TimeZone::UTC, 64);
    occs.iter().find(|o| o.key == occurrence).map(|o| o.start)
}

/// Whether the index row `data` is a series' own event (not a changed
/// occurrence, and repeating).
fn is_series(data: &str) -> bool {
    serde_json::from_str::<Indexed>(data)
        .is_ok_and(|ev| ev.recurrence_key.is_none() && (ev.rule.is_some() || !ev.rdates.is_empty()))
}

fn is_changed_occurrence(data: &str) -> bool {
    serde_json::from_str::<Indexed>(data).is_ok_and(|ev| ev.recurrence_key.is_some())
}

/// Whether `occurrence` is an occurrence of the series `data` that is not
/// changed on its own (rule expansion: run it with [`blocking`]).
pub(super) fn open_occurrence(data: &str, occurrence: i64) -> bool {
    is_series(data) && occurrence_start(data, occurrence).is_some()
}

/// The scope a new event is saved as.
fn new_scope(fields: &EventFields) -> EditScope {
    if matches!(fields.repeat, Repeat::Rule(_)) {
        EditScope::Series
    } else {
        EditScope::Single
    }
}

/// The item text and event key the editor works on for `e` (with the
/// changed occurrence for `occurrence` made, when one is asked for).
fn target_of(
    e: &WritableEvent,
    occurrence: Option<i64>,
    now: i64,
) -> std::result::Result<(Vec<u8>, String), NotEditable> {
    if e.raw.len() > MAX_EVENT_ITEM_BYTES {
        return Err(NotEditable::TooLarge);
    }
    match occurrence {
        None => Ok((e.raw.clone(), e.event_key.clone())),
        Some(occ) => {
            if !is_series(&e.data) || occurrence_start(&e.data, occ).is_none() {
                return Err(NotEditable::NotAnOccurrence);
            }
            edit::with_override(&e.raw, &e.event_key, occ, now)
        }
    }
}

/// The editor of `e` (`own` the account's address).
fn build_editor(
    e: &WritableEvent,
    occurrence: Option<i64>,
    own: &str,
    series_event: Option<CalendarEventId>,
    now: i64,
) -> EventEditor {
    let mut view = EventEditor {
        event: e.id,
        series_event,
        calendar: e.calendar.id,
        account: e.calendar.account,
        calendar_name: e.calendar.name.clone(),
        scope: if occurrence.is_some() {
            EditScope::Occurrence
        } else {
            EditScope::Single
        },
        occurrence,
        revision: e.etag.clone(),
        not_editable: None,
        fields: None,
        locked: Vec::new(),
        changed_days: Vec::new(),
        removed_days: 0,
        sends_updates: false,
    };
    let read = target_of(e, occurrence, now).and_then(|(raw, key)| edit::editor(&raw, &key, own));
    match read {
        Ok(editor) => {
            view.scope = editor.scope;
            view.sends_updates =
                !editor.fields.attendees.is_empty() || !editor.locked.contains(&"attendees");
            view.fields = Some(editor.fields);
            view.locked = editor.locked;
            view.changed_days = editor.changed_days;
            view.removed_days = editor.removed_days;
            if e.calendar.read_only {
                view.not_editable = Some(NotEditable::ReadOnlyCalendar);
            } else if e.etag.is_none() {
                view.not_editable = Some(NotEditable::NoVersion);
            }
        }
        Err(why) => {
            view.not_editable = Some(if e.calendar.read_only {
                NotEditable::ReadOnlyCalendar
            } else {
                why
            });
        }
    }
    view
}

impl Scope {
    /// Event `id` looked up for a change (404 for anything not the owner's
    /// in the accounts the scope sees).
    pub(super) async fn writable_event(&self, id: CalendarEventId) -> Result<WritableEvent> {
        let visible = self.visible().await?;
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.writable_calendar_event(&owner, &visible, id))
            .await?
            .ok_or_else(|| event_not_found(id))
    }

    /// Calendar `id` of the owner (shown, on an account the scope sees, on
    /// its current host).
    pub(super) async fn writable_cal(&self, id: DavCollectionId) -> Result<WritableCalendar> {
        let visible = self.visible().await?;
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.writable_calendar(&owner, &visible, id))
            .await?
            .ok_or_else(|| calendar_not_found(id))
    }

    /// The address of account `account` (its own events are not meetings).
    pub(super) async fn own_address(&self, account: crate::model::AccountId) -> Result<String> {
        Ok(self
            .accounts()
            .await?
            .into_iter()
            .find(|a| a.id == account)
            .map_or_default(|a| a.config.email))
    }

    /// Refuses a change of `e` WeMailIt never makes, whatever the version:
    /// a read-only calendar, no version known, a meeting, a cancelled
    /// event. Answers the stored version.
    async fn refuse_early(&self, e: &WritableEvent) -> Result<String> {
        if e.calendar.read_only {
            return Err(refused(NotEditable::ReadOnlyCalendar));
        }
        let Some(etag) = e.etag.clone() else {
            return Err(refused(NotEditable::NoVersion));
        };
        let own = self.own_address(e.calendar.account).await?;
        let (raw, key) = (e.raw.clone(), e.event_key.clone());
        let read = blocking(move || edit::editor(&raw, &key, &own)).await?;
        match read {
            Err(why @ (NotEditable::Meeting | NotEditable::Cancelled)) => Err(refused(why)),
            _ => Ok(etag),
        }
    }

    /// [`OwnerHandle::check_calendar`](crate::OwnerHandle::check_calendar).
    pub(crate) async fn check_calendar(&self, id: DavCollectionId) -> Result<EventTarget> {
        let cal = self.writable_cal(id).await?;
        Ok(EventTarget {
            account: cal.account,
            calendar: cal.id,
        })
    }

    /// [`OwnerHandle::check_calendar_event`](crate::OwnerHandle::check_calendar_event).
    pub(crate) async fn check_calendar_event(&self, id: CalendarEventId) -> Result<EventTarget> {
        let e = self.writable_event(id).await?;
        Ok(EventTarget {
            account: e.calendar.account,
            calendar: e.calendar.id,
        })
    }

    /// The editor of `e` as stored now.
    async fn editor_of(&self, e: WritableEvent, occurrence: Option<i64>) -> Result<EventEditor> {
        let own = self.own_address(e.calendar.account).await?;
        // A changed occurrence: its series' event, for "All Events".
        let series_event = if is_changed_occurrence(&e.data) {
            let raw = e.raw.clone();
            let key = e.event_key.clone();
            match blocking(move || edit::series_key(&raw, &key)).await? {
                Some(series) => {
                    let owner = self.owner.clone();
                    let (cal, href_key) = (e.calendar.id, e.href_key.clone());
                    self.db()
                        .read(move |s| s.calendar_event_by_key(&owner, cal, &href_key, &series))
                        .await?
                }
                None => None,
            }
        } else {
            None
        };
        let now = unix_now();
        blocking(move || build_editor(&e, occurrence, &own, series_event, now)).await
    }

    /// Whether `occurrence` is still a day of the series `e` that is not
    /// changed on its own (the rule expanded off the runtime).
    async fn occurrence_open(&self, e: &WritableEvent, occurrence: i64) -> Result<bool> {
        let data = e.data.clone();
        blocking(move || open_occurrence(&data, occurrence)).await
    }

    /// The day `occurrence` of the series `e` when it is changed on its own:
    /// that day's own event (in the same item, of the same series).
    async fn changed_day(
        &self,
        e: &WritableEvent,
        occurrence: i64,
    ) -> Result<Option<WritableEvent>> {
        let owner = self.owner.clone();
        let (cal, href_key) = (e.calendar.id, e.href_key.clone());
        let rows = self
            .db()
            .read(move |s| s.calendar_events_of_item(&owner, cal, &href_key))
            .await?;
        let (raw, series) = (e.raw.clone(), e.event_key.clone());
        let found = blocking(move || {
            rows.into_iter()
                .find(|(_, key, data)| {
                    serde_json::from_str::<Indexed>(data)
                        .is_ok_and(|ev| ev.recurrence_key == Some(occurrence))
                        && edit::series_key(&raw, key).as_deref() == Some(series.as_str())
                })
                .map(|(id, _, _)| id)
        })
        .await?;
        match found {
            Some(id) => Ok(self.writable_event(id).await.ok()),
            None => Ok(None),
        }
    }

    /// The editor of `e`, or of its day `occurrence` ("This Event Only").
    /// When that day was changed on its own meanwhile, the answer is that
    /// day's own editor (scope `occurrence`, its own event), never the
    /// series'; when it is no longer a day of the series at all, the editor
    /// says `not_an_occurrence`.
    pub(super) async fn editor_for(
        &self,
        e: WritableEvent,
        occurrence: Option<i64>,
    ) -> Result<EventEditor> {
        if let Some(occ) = occurrence {
            if !self.occurrence_open(&e, occ).await? {
                if let Some(day) = self.changed_day(&e, occ).await? {
                    return self.editor_of(day, None).await;
                }
            }
        }
        self.editor_of(e, occurrence).await
    }

    /// The editor of the event stored now at `href_key` with `event_key`
    /// in `cal` (after a write or a newer version fetched).
    pub(super) async fn editor_by_key(
        &self,
        cal: DavCollectionId,
        href_key: String,
        event_key: String,
        occurrence: Option<i64>,
    ) -> Result<Option<EventEditor>> {
        let owner = self.owner.clone();
        let id = self
            .db()
            .read(move |s| s.calendar_event_by_key(&owner, cal, &href_key, &event_key))
            .await?;
        let Some(id) = id else { return Ok(None) };
        let Ok(e) = self.writable_event(id).await else {
            return Ok(None);
        };
        // The occurrence may have been changed on its own meanwhile.
        self.editor_for(e, occurrence).await.map(Some)
    }

    /// [`OwnerHandle::calendar_event_editor`](crate::OwnerHandle::calendar_event_editor).
    pub(crate) async fn calendar_event_editor(
        &self,
        id: CalendarEventId,
        occurrence: Option<i64>,
    ) -> Result<EventEditor> {
        let e = self.writable_event(id).await?;
        self.editor_for(e, occurrence).await
    }

    /// `PUT`s `body` at `href` of `cal` under `condition`, then fetches the
    /// item again.
    pub(super) async fn put_item(
        &self,
        cal: &WritableCalendar,
        href: &str,
        body: Vec<u8>,
        condition: Condition,
    ) -> Result<Put> {
        let cal_href = cal.href.clone();
        self.in_session(cal.account, &cal.host, async |session: &mut DavSession| {
            let url = session.endpoint().url(href)?;
            Ok(match session.put(url, body, ICALENDAR, condition).await? {
                WriteOutcome::Done { etag } => Put::Done {
                    fetched: fetch_one(session, &cal_href, href).await,
                    etag,
                },
                WriteOutcome::Changed => Put::Changed(fetch_one(session, &cal_href, href).await),
                WriteOutcome::Gone => Put::Gone,
            })
        })
        .await
    }

    /// Stores `item` (fetched from `cal`) with its index; whether it was
    /// kept (the storage caps may leave it out).
    pub(super) async fn store_item(&self, cal: &WritableCalendar, item: Fetched) -> Result<bool> {
        let (item, index) = blocking(move || {
            let index = ItemIndex::of(DavKind::Calendar, &item.body);
            (item, index)
        })
        .await?;
        let owner = self.owner.clone();
        let (account, id, host, caps) = (cal.account, cal.id, cal.host.clone(), self.dav_caps());
        self.db()
            .call(move |s| {
                let stored = s.store_dav_items(
                    &owner,
                    account,
                    id,
                    &host,
                    &[NewItem {
                        href: &item.href,
                        key: &item.key,
                        etag: item.etag.as_deref(),
                        raw: &item.body,
                        index: &index,
                    }],
                    caps,
                )?;
                Ok(matches!(stored, Some(done) if done.stored == 1))
            })
            .await
    }

    /// Removes the stored item at `href_key` of `cal` (gone from the server).
    pub(super) async fn forget_item(&self, cal: &WritableCalendar, href_key: &str) -> Result<()> {
        let owner = self.owner.clone();
        let (account, id, host, key) = (cal.account, cal.id, cal.host.clone(), href_key.to_owned());
        self.db()
            .call(move |s| s.remove_dav_item(&owner, account, id, &host, &key))
            .await
            .map(|_| ())
    }

    /// The answer to a write of `event_key` at `href` of `cal` (`scope`: the
    /// event changed).
    #[allow(clippy::too_many_arguments)] // the write, where, and what was written
    async fn written(
        &self,
        cal: &WritableCalendar,
        href: &str,
        event_key: String,
        occurrence_after: Option<i64>,
        put: Put,
        body: Vec<u8>,
        scope: EditScope,
    ) -> Result<EventWrite> {
        let href_key = path_key(href);
        match put {
            Put::Done { fetched, etag } => {
                let item = fetched.unwrap_or_else(|| Fetched {
                    href: href.to_owned(),
                    key: href_key.clone(),
                    etag,
                    body,
                });
                let kept = match self.store_item(cal, item).await {
                    Ok(kept) => kept,
                    Err(e) => {
                        tracing::info!(
                            owner = %self.owner,
                            account = %cal.account,
                            error = %e,
                            "a saved event could not be stored here"
                        );
                        false
                    }
                };
                let editor = if kept {
                    self.editor_by_key(cal.id, href_key, event_key, occurrence_after)
                        .await
                        .ok()
                        .flatten()
                } else {
                    None
                };
                Ok(EventWrite::Saved {
                    kept: editor.is_some(),
                    event: editor.as_ref().map(|e| e.event),
                    editor: editor.map(Box::new),
                    changed: true,
                    scope,
                })
            }
            Put::Changed(fetched) => Ok(EventWrite::Changed(
                self.newer(cal, fetched, href_key, event_key, occurrence_after)
                    .await?
                    .map(Box::new),
            )),
            Put::Gone => {
                self.forget_item(cal, &href_key).await?;
                Ok(EventWrite::Gone)
            }
        }
    }

    /// Stores the newer version `fetched` (if read) and answers its editor
    /// (of the day `occurrence`, when one was edited: that day's own event
    /// if it was changed on its own meanwhile).
    pub(super) async fn newer(
        &self,
        cal: &WritableCalendar,
        fetched: Option<Fetched>,
        href_key: String,
        event_key: String,
        occurrence: Option<i64>,
    ) -> Result<Option<EventEditor>> {
        match fetched {
            Some(item) => {
                if self.store_item(cal, item).await? {
                    self.editor_by_key(cal.id, href_key, event_key, occurrence)
                        .await
                } else {
                    Ok(None)
                }
            }
            None => Ok(None),
        }
    }

    /// [`OwnerHandle::create_calendar_event`](crate::OwnerHandle::create_calendar_event).
    pub(crate) async fn create_calendar_event(
        &self,
        calendar: DavCollectionId,
        fields: EventFields,
        gate: SendGate,
    ) -> Result<EventWrite> {
        let cal = self.writable_cal(calendar).await?;
        if cal.read_only {
            return Err(refused(NotEditable::ReadOnlyCalendar));
        }
        let fields = fields.normalized();
        let own = self.own_address(cal.account).await?;
        let mut problems = edit::check(None, &fields);
        problems.extend(edit::check_attendees(None, &fields, &own));
        if !problems.is_empty() {
            return Ok(EventWrite::Invalid(problems));
        }
        let scope = new_scope(&fields);
        // The calendar server invites everyone listed.
        let told = u32::try_from(fields.attendees.len()).unwrap_or(u32::MAX);
        let now = unix_now();
        let uid = crate::contacts::edit::new_uid()?;
        let item_uid = uid.clone();
        let body = blocking(move || edit::new_event(&item_uid, &fields, now, &own)).await?;
        if body.len() > MAX_EVENT_ITEM_BYTES {
            return Ok(EventWrite::Invalid(vec![too_large()]));
        }
        let href = member_href(&cal.href, &uid);
        if !gate.check(told) {
            return Err(over_sending_limits());
        }
        let put = self
            .put_item(&cal, &href, body.clone(), Condition::IfNoneMatchAny)
            .await?;
        if let Put::Changed(_) = put {
            // Something is at a new random address: never written over.
            return Err(Error::Busy(
                "Saving the event did not work; try again".into(),
            ));
        }
        if matches!(put, Put::Done { .. }) {
            gate.count(told);
        }
        let key = crate::calendar::event::event_key(Some(&uid), None);
        self.written(&cal, &href, key, None, put, body, scope).await
    }

    /// The answer when `occurrence` of `e` is not a day of the series that
    /// can be changed any more: changed elsewhere with that day's own event
    /// when it was changed on its own, else refused.
    async fn closed_occurrence(
        &self,
        e: &WritableEvent,
        occurrence: i64,
    ) -> Result<Option<EventEditor>> {
        if self.occurrence_open(e, occurrence).await? {
            return Ok(None);
        }
        match self.changed_day(e, occurrence).await? {
            Some(day) => Ok(Some(self.editor_of(day, None).await?)),
            None => Err(refused(NotEditable::NotAnOccurrence)),
        }
    }

    /// [`OwnerHandle::update_calendar_event`](crate::OwnerHandle::update_calendar_event).
    ///
    /// `base` must be what the stored event reads as now; when it is not,
    /// or `revision` is not the stored version, nothing is written and the
    /// answer is `Changed` with the stored version.
    pub(crate) async fn update_calendar_event(
        &self,
        id: CalendarEventId,
        occurrence: Option<i64>,
        revision: String,
        base: EventFields,
        fields: EventFields,
        gate: SendGate,
    ) -> Result<EventWrite> {
        let e = self.writable_event(id).await?;
        let etag = self.refuse_early(&e).await?;
        if etag != revision {
            return Ok(EventWrite::Changed(Some(Box::new(
                self.editor_for(e, occurrence).await?,
            ))));
        }
        if let Some(occ) = occurrence {
            // That day changed on its own meanwhile: its own event is the
            // one to edit now, never the series.
            if let Some(day) = self.closed_occurrence(&e, occ).await? {
                return Ok(EventWrite::Changed(Some(Box::new(day))));
            }
        }
        let own = self.own_address(e.calendar.account).await?;
        let now = unix_now();
        let target = e.clone();
        let own_read = own.clone();
        let (raw, key, stored, everyone) = blocking(move || {
            let (raw, key) = target_of(&target, occurrence, now)?;
            let stored = edit::editor(&raw, &key, &own_read)?;
            let everyone = edit::meeting_of(&raw, &key, &own_read)
                .filter(|m| m.organizer)
                .map_or(0, |m| m.attendees);
            Ok::<_, NotEditable>((raw, key, stored, everyone))
        })
        .await?
        .map_err(refused)?;
        let fields = fields.normalized();
        let mut problems = edit::check(Some(&stored), &fields);
        problems.extend(edit::check_attendees(Some(&stored), &fields, &own));
        if !problems.is_empty() {
            return Ok(EventWrite::Invalid(problems));
        }
        if base.normalized() != stored.fields {
            // Not what the stored event reads as: never written over.
            return Ok(EventWrite::Changed(Some(Box::new(
                self.editor_for(e, occurrence).await?,
            ))));
        }
        let scope = stored.scope;
        let told = edit::people_told(&stored.fields, &fields, everyone);
        let (apply_raw, apply_key) = (raw.clone(), key.clone());
        let applied =
            blocking(move || edit::apply(&apply_raw, &apply_key, &stored, &fields, now, &own))
                .await?
                .map_err(refused)?;
        let body = match applied {
            Applied::Unchanged => {
                // Nothing differs: nothing written, nothing to record.
                let editor = self.editor_for(e.clone(), occurrence).await?;
                return Ok(EventWrite::Saved {
                    kept: true,
                    event: Some(editor.event),
                    editor: Some(Box::new(editor)),
                    changed: false,
                    scope,
                });
            }
            Applied::Changed(body) => body,
        };
        if body.len() > MAX_EVENT_ITEM_BYTES {
            return Ok(EventWrite::Invalid(vec![too_large()]));
        }
        if !gate.check(told) {
            return Err(over_sending_limits());
        }
        let put = self
            .put_item(&e.calendar, &e.href, body.clone(), Condition::IfMatch(etag))
            .await?;
        if matches!(put, Put::Done { .. }) {
            gate.count(told);
        }
        // After a write the occurrence is the changed occurrence's own
        // event (its key); on a conflict the same day again (its own event
        // if another app changed it on its own meanwhile).
        match put {
            Put::Changed(fetched) => Ok(EventWrite::Changed(
                self.newer(
                    &e.calendar,
                    fetched,
                    e.href_key.clone(),
                    e.event_key.clone(),
                    occurrence,
                )
                .await?
                .map(Box::new),
            )),
            other => {
                self.written(&e.calendar, &e.href, key, None, other, body, scope)
                    .await
            }
        }
    }

    /// [`OwnerHandle::delete_calendar_event`](crate::OwnerHandle::delete_calendar_event).
    ///
    /// `series`: the whole event (every occurrence); else one occurrence of
    /// a series (`occurrence`, or the changed occurrence `id`) or the one
    /// event `id`. A changed day stored without its series (an invitation to
    /// one day of someone's series) is deleted as an event of its own.
    ///
    /// Meetings (round three), `tell`: the account's meeting, whole, tells
    /// the attendees (the calendar server sends the cancellation) or, not
    /// told, has its attendees marked `SCHEDULE-AGENT=NONE` first so the
    /// server sends nothing; one day of it is always told. Someone else's
    /// meeting is deleted whole only: told, the organizer gets a decline
    /// (from the server, `Schedule-Reply: T`, or from WeMailIt when it
    /// answers for this event); not told, `Schedule-Reply: F`. A cancelled
    /// event is removed and nobody is told.
    #[allow(clippy::too_many_lines)] // each kind of event and who is told
    pub(crate) async fn delete_calendar_event(
        &self,
        id: CalendarEventId,
        occurrence: Option<i64>,
        series: bool,
        revision: String,
        tell: bool,
        gate: SendGate,
    ) -> Result<EventDelete> {
        let e = self.writable_event(id).await?;
        if e.calendar.read_only {
            return Err(refused(NotEditable::ReadOnlyCalendar));
        }
        let Some(etag) = e.etag.clone() else {
            return Err(refused(NotEditable::NoVersion));
        };
        let own = self.own_address(e.calendar.account).await?;
        let (raw, key, own_text) = (e.raw.clone(), e.event_key.clone(), own.clone());
        let meeting = blocking(move || edit::meeting_of(&raw, &key, &own_text))
            .await?
            .ok_or_else(|| refused(NotEditable::Unreadable))?;
        let changed_day = is_changed_occurrence(&e.data);
        let lone = if changed_day && !series && occurrence.is_none() {
            let (raw, key) = (e.raw.clone(), e.event_key.clone());
            blocking(move || edit::series_key(&raw, &key).is_none()).await?
        } else {
            false
        };
        let whole = series || lone || (occurrence.is_none() && !changed_day);
        if (meeting.invited || meeting.cancelled) && !whole {
            return Err(Error::Refused(
                "Someone else's meeting, or a cancelled one, is removed as a whole here. \
                 Nothing was changed"
                    .into(),
            ));
        }
        if meeting.organizer && !meeting.cancelled && !whole && !tell {
            return Err(Error::invalid_config(
                "tell",
                "one day of a meeting is deleted with the attendees told",
            ));
        }
        if etag != revision {
            return Ok(EventDelete::Changed(Some(Box::new(
                self.editor_for(e, occurrence).await?,
            ))));
        }
        if let (false, Some(occ)) = (series, occurrence) {
            if let Some(day) = self.closed_occurrence(&e, occ).await? {
                return Ok(EventDelete::Changed(Some(Box::new(day))));
            }
        }
        // Who is told: the account's meeting, everyone invited (a
        // cancellation); someone else's, its organizer (a decline).
        let told = if meeting.cancelled || !tell {
            0
        } else if meeting.organizer {
            u32::try_from(meeting.attendees).unwrap_or(u32::MAX)
        } else {
            u32::from(meeting.invited)
        };
        if !gate.check(told) {
            return Err(over_sending_limits());
        }
        if !whole {
            let answer = self.delete_occurrence(e, occurrence, etag, &own).await?;
            if matches!(answer, EventDelete::Deleted { .. }) {
                gate.count(told);
            }
            return Ok(answer);
        }
        let how = if meeting.cancelled {
            WholeDelete::told(Some(false))
        } else if meeting.invited {
            WholeDelete::told(Some(tell && !meeting.client_replies))
        } else if meeting.organizer && !tell {
            WholeDelete {
                schedule_reply: None,
                silence: true,
            }
        } else {
            WholeDelete::told(None)
        };
        let decline = meeting.invited && !meeting.cancelled && tell && meeting.client_replies;
        let reply_from = decline.then(|| e.raw.clone());
        let account = e.calendar.account;
        let answer = self.delete_whole(e, etag, &own, how).await?;
        if reply_from.is_none() && matches!(answer, EventDelete::Deleted { .. }) {
            // The calendar server told them.
            gate.count(told);
        }
        if let (Some(raw), EventDelete::Deleted { .. } | EventDelete::Gone { .. }) =
            (reply_from, &answer)
        {
            // Deleted: WeMailIt tells the organizer (it answers for this
            // event), on the same condition it is counted; a failure to
            // send is logged, the delete stands.
            gate.count(told);
            if let Err(err) = self
                .send_answer(account, raw, &own, PartStat::Declined, None)
                .await
            {
                tracing::info!(
                    owner = %self.owner,
                    account = %account,
                    error = %err,
                    "a decline could not be sent"
                );
            }
        }
        Ok(answer)
    }

    #[allow(clippy::too_many_lines)] // copy, silence, delete and their outcomes in order
    pub(super) async fn delete_whole(
        &self,
        e: WritableEvent,
        etag: String,
        own: &str,
        how: WholeDelete,
    ) -> Result<EventDelete> {
        let (raw, key) = (e.raw.clone(), e.event_key.clone());
        let facts = blocking(move || {
            edit::deletable(&raw, &key)?;
            let (summary, start, all_day, start_date) = edit::summary_of(&raw);
            Ok::<_, NotEditable>(DeletedEventFacts {
                summary,
                start,
                all_day,
                start_date,
            })
        })
        .await?
        .map_err(refused)?;
        // Nobody told: the attendees are marked first (the copy kept is
        // the event as it was, so Put Back invites them again).
        let silenced = if how.silence {
            let (raw, own_text) = (e.raw.clone(), own.to_owned());
            Some(
                blocking(move || crate::calendar::itip::without_scheduling(&raw, &own_text))
                    .await?
                    .map_err(refused)?,
            )
        } else {
            None
        };
        let cal = e.calendar.clone();
        let href = e.href.clone();
        self.in_session(cal.account, &cal.host, async |session: &mut DavSession| {
            let url = session.endpoint().url(&href)?;
            let owner = self.owner.clone();
            let copy_of = e.clone();
            let at = unix_now();
            let kept = self
                .db()
                .call(move |s| s.keep_deleted_event(&owner, &copy_of, &facts, at))
                .await?;
            let KeptCopy::Kept(copy) = kept else {
                return Ok(EventDelete::CopyNotKept);
            };
            let mut etag = etag;
            if let Some(body) = silenced {
                let marked = session
                    .put(
                        url.clone(),
                        body,
                        ICALENDAR,
                        Condition::IfMatch(etag.clone()),
                    )
                    .await;
                let next = match marked {
                    Ok(WriteOutcome::Done { etag: Some(tag) }) => Some(tag),
                    Ok(WriteOutcome::Done { etag: None }) => fetch_one(session, &cal.href, &href)
                        .await
                        .and_then(|f| f.etag),
                    Ok(WriteOutcome::Changed) => {
                        let account = cal.account;
                        self.db()
                            .call(move |s| s.remove_deleted_event(account, copy))
                            .await?;
                        let fetched = fetch_one(session, &cal.href, &e.href).await;
                        return Ok(EventDelete::Changed(
                            self.newer(
                                &cal,
                                fetched,
                                e.href_key.clone(),
                                e.event_key.clone(),
                                None,
                            )
                            .await?
                            .map(Box::new),
                        ));
                    }
                    Ok(WriteOutcome::Gone) => {
                        self.forget_item(&cal, &e.href_key).await?;
                        return Ok(EventDelete::Gone {
                            copy: Some(copy),
                            whole: true,
                        });
                    }
                    Err(_) => None,
                };
                let Some(tag) = next else {
                    tracing::info!(
                        owner = %self.owner,
                        account = %cal.account,
                        "a meeting could not be marked before deleting it; its copy is kept"
                    );
                    return Ok(EventDelete::Unavailable {
                        copy: Some(copy),
                        whole: true,
                    });
                };
                etag = tag;
            }
            let answer = match session.delete_with(url, etag, how.schedule_reply).await {
                Ok(answer) => answer,
                Err(err) => {
                    tracing::info!(
                        owner = %self.owner,
                        account = %cal.account,
                        error = %err,
                        "deleting an event got no answer; its copy is kept"
                    );
                    return Ok(EventDelete::Unavailable {
                        copy: Some(copy),
                        whole: true,
                    });
                }
            };
            match answer {
                WriteOutcome::Done { .. } => {
                    if let Err(err) = self.forget_item(&cal, &e.href_key).await {
                        tracing::info!(
                            owner = %self.owner,
                            account = %cal.account,
                            error = %err,
                            "a deleted event is still stored here"
                        );
                    }
                    Ok(EventDelete::Deleted {
                        copy: Some(copy),
                        whole: true,
                    })
                }
                WriteOutcome::Changed => {
                    let account = cal.account;
                    self.db()
                        .call(move |s| s.remove_deleted_event(account, copy))
                        .await?;
                    let fetched = fetch_one(session, &cal.href, &e.href).await;
                    Ok(EventDelete::Changed(
                        self.newer(&cal, fetched, e.href_key.clone(), e.event_key.clone(), None)
                            .await?
                            .map(Box::new),
                    ))
                }
                WriteOutcome::Gone => {
                    self.forget_item(&cal, &e.href_key).await?;
                    Ok(EventDelete::Gone {
                        copy: Some(copy),
                        whole: true,
                    })
                }
            }
        })
        .await
    }

    /// Deletes one day of a series: the series is changed to leave it out
    /// (`EXDATE`). A day changed on its own (`e` itself, its own event) is
    /// first kept under Recently Deleted as an event of its own (its time,
    /// place and notes), so restoring it puts it back as a separate event;
    /// no copy, no delete.
    #[allow(clippy::too_many_lines)] // the copy, the change, and each answer
    async fn delete_occurrence(
        &self,
        e: WritableEvent,
        occurrence: Option<i64>,
        etag: String,
        own: &str,
    ) -> Result<EventDelete> {
        let now = unix_now();
        let copy_uid = if occurrence.is_none() && is_changed_occurrence(&e.data) {
            Some(crate::contacts::edit::new_uid()?)
        } else {
            None
        };
        let (raw, key, own_text) = (e.raw.clone(), e.event_key.clone(), own.to_owned());
        let cal_href = e.calendar.href.clone();
        let (body, copy) = blocking(move || {
            let body = edit::remove_occurrence(&raw, &key, occurrence, now, &own_text)?;
            let copy = match copy_uid {
                Some(uid) => {
                    let item = edit::detached_occurrence(&raw, &key, &uid, now)?;
                    let (summary, start, all_day, start_date) = edit::summary_of(&item);
                    Some((
                        member_href(&cal_href, &uid),
                        item,
                        DeletedEventFacts {
                            summary,
                            start,
                            all_day,
                            start_date,
                        },
                    ))
                }
                None => None,
            };
            Ok::<_, NotEditable>((body, copy))
        })
        .await?
        .map_err(refused)?;
        if body.len() > MAX_EVENT_ITEM_BYTES {
            return Err(refused(NotEditable::TooLarge));
        }
        let cal = e.calendar.clone();
        let href = e.href.clone();
        let answer = self
            .in_session(cal.account, &cal.host, async |session: &mut DavSession| {
                // The copy first: no copy, no delete.
                let kept = match copy {
                    Some((copy_href, item, facts)) => {
                        let owner = self.owner.clone();
                        let c = cal.clone();
                        let at = unix_now();
                        // The series and the day: restoring is refused while
                        // that day is still there (a delete without an
                        // answer may not have happened).
                        let (series_href, day_key) = (e.href.clone(), e.event_key.clone());
                        let kept = self
                            .db()
                            .call(move |s| {
                                s.keep_deleted_event_copy(
                                    &owner,
                                    &c,
                                    (&copy_href, Some((&series_href, &day_key, None))),
                                    &item,
                                    &facts,
                                    at,
                                )
                            })
                            .await?;
                        let KeptCopy::Kept(id) = kept else {
                            return Ok(DayAnswer::CopyNotKept);
                        };
                        Some(id)
                    }
                    None => None,
                };
                let url = session.endpoint().url(&href)?;
                let outcome = match session
                    .put(url, body.clone(), ICALENDAR, Condition::IfMatch(etag))
                    .await
                {
                    Ok(outcome) => outcome,
                    // Without a copy nothing is lost: the error as it is.
                    Err(err) if kept.is_none() => return Err(err),
                    Err(err) => {
                        tracing::info!(
                            owner = %self.owner,
                            account = %cal.account,
                            error = %err,
                            "deleting a changed day got no answer; its copy is kept"
                        );
                        return Ok(DayAnswer::Unavailable(kept));
                    }
                };
                Ok(match outcome {
                    WriteOutcome::Done { etag } => DayAnswer::Done {
                        fetched: fetch_one(session, &cal.href, &href).await,
                        etag,
                        copy: kept,
                    },
                    WriteOutcome::Changed => {
                        if let Some(copy) = kept {
                            let account = cal.account;
                            self.db()
                                .call(move |s| s.remove_deleted_event(account, copy))
                                .await?;
                        }
                        DayAnswer::Changed(fetch_one(session, &cal.href, &href).await)
                    }
                    WriteOutcome::Gone => DayAnswer::Gone(kept),
                })
            })
            .await?;
        match answer {
            DayAnswer::CopyNotKept => Ok(EventDelete::CopyNotKept),
            DayAnswer::Unavailable(copy) => Ok(EventDelete::Unavailable { copy, whole: false }),
            DayAnswer::Done {
                fetched,
                etag,
                copy,
            } => {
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
                        "a changed series could not be stored here"
                    );
                }
                Ok(EventDelete::Deleted { copy, whole: false })
            }
            DayAnswer::Changed(fetched) => Ok(EventDelete::Changed(
                self.newer(
                    &e.calendar,
                    fetched,
                    e.href_key.clone(),
                    e.event_key.clone(),
                    occurrence,
                )
                .await?
                .map(Box::new),
            )),
            DayAnswer::Gone(copy) => {
                self.forget_item(&e.calendar, &e.href_key).await?;
                Ok(EventDelete::Gone { copy, whole: false })
            }
        }
    }

    /// [`OwnerHandle::deleted_calendar_events`](crate::OwnerHandle::deleted_calendar_events).
    pub(crate) async fn deleted_calendar_events(&self) -> Result<Vec<DeletedEvent>> {
        let visible = self.visible().await?;
        let owner = self.owner.clone();
        let now = unix_now();
        let rows = self
            .db()
            .call(move |s| s.deleted_events(&owner, &visible, now))
            .await?;
        // Each account's addresses, for a copy kept before its meeting
        // facts were (read from the copy then).
        let mut owns: Vec<(crate::model::AccountId, Vec<String>)> = Vec::new();
        for r in &rows {
            if r.meeting.is_none() && !owns.iter().any(|(a, _)| *a == r.account) {
                owns.push((r.account, self.known_addresses(r.account).await?));
            }
        }
        blocking(move || {
            rows.into_iter()
                .map(|r| {
                    let facts = r.meeting.clone().unwrap_or_else(|| {
                        let own = owns
                            .iter()
                            .find(|(a, _)| *a == r.account)
                            .map_or(&[][..], |(_, o)| o.as_slice());
                        r.raw
                            .as_deref()
                            .and_then(|raw| DeletedMeeting::of(raw, own))
                            .unwrap_or_default()
                    });
                    DeletedEvent {
                        id: r.id,
                        account: r.account,
                        calendar: r.calendar,
                        calendar_name: r.calendar_name,
                        summary: r.summary,
                        start: r.start,
                        all_day: r.all_day,
                        start_date: r.start_date,
                        deleted_at: r.deleted_at,
                        people: facts.people,
                        invited: facts.invited,
                        your_answer: facts
                            .answer
                            .as_deref()
                            .filter(|_| facts.invited)
                            .map(crate::calendar::meeting::partstat_of),
                        answers_by_wemailit: facts.invited && facts.client,
                    }
                })
                .collect()
        })
        .await
    }

    /// The addresses that are account `account` itself
    /// ([`crate::store::account_addresses`]).
    pub(super) async fn known_addresses(
        &self,
        account: crate::model::AccountId,
    ) -> Result<Vec<String>> {
        Ok(self
            .accounts()
            .await?
            .into_iter()
            .find(|a| a.id == account)
            .map_or_else(Vec::new, |a| crate::store::account_addresses(&a.config)))
    }

    /// How many people putting `copy` back invites again: the account's own
    /// meeting, not cancelled, its people counted over every event of the
    /// item (Meetings D6, review L2); else 0.
    async fn people_of(&self, copy: &crate::store::DeletedCopy) -> Result<u32> {
        let (account, id) = (copy.account, copy.id);
        let stored = self
            .db()
            .read(move |s| s.deleted_event_meeting(account, id))
            .await?;
        if let Some(m) = stored {
            return Ok(m.people);
        }
        let own = self.known_addresses(copy.account).await?;
        let raw = copy.raw.clone();
        blocking(move || DeletedMeeting::of(&raw, &own).map_or(0, |m| m.people)).await
    }

    /// [`OwnerHandle::restore_calendar_events`](crate::OwnerHandle::restore_calendar_events).
    pub(crate) async fn restore_calendar_events(
        &self,
        ids: Vec<i64>,
        invite_again: bool,
        gate: SendGate,
    ) -> Result<Vec<EventRestoreResult>> {
        if ids.is_empty() || ids.len() > MAX_RESTORE_EVENTS {
            return Err(Error::invalid_config(
                "ids",
                format!("must be 1 to {MAX_RESTORE_EVENTS} events"),
            ));
        }
        let visible = self.visible().await?;
        let now = unix_now();
        // Every id first: one not the owner's ends the request.
        let mut copies: Vec<crate::store::DeletedCopy> = Vec::new();
        for id in ids {
            if copies.iter().any(|c| c.id == id) {
                continue;
            }
            let owner = self.owner.clone();
            let seen = visible.clone();
            let copy = self
                .db()
                .read(move |s| s.deleted_event_copy(&owner, &seen, id, now))
                .await?
                .ok_or(Error::NotFound {
                    what: "deleted event",
                    id,
                })?;
            copies.push(copy);
        }
        // Meetings D6: a meeting of the account's with people is put back
        // (and its people invited again) only when the person said so.
        if !invite_again {
            for copy in &copies {
                if self.people_of(copy).await? > 0 {
                    return Err(Error::invalid_config(
                        "inviteAgain",
                        "putting back a meeting with people invites them again; confirm with \
                         Put Back And Invite Again",
                    ));
                }
            }
        }
        let mut out = Vec::with_capacity(copies.len());
        let mut failed = false;
        for copy in copies {
            let outcome = if failed {
                EventRestoreOutcome::NotTried
            } else {
                match self.restore_event(&copy, &gate).await {
                    Ok(outcome) => outcome,
                    Err(e @ (Error::Busy(_) | Error::NotFound { .. } | Error::TooMany(_)))
                        if out.is_empty() =>
                    {
                        return Err(e)
                    }
                    Err(e) => {
                        tracing::info!(
                            owner = %self.owner,
                            account = %copy.account,
                            error = %e,
                            "restoring an event failed"
                        );
                        failed = true;
                        EventRestoreOutcome::Unavailable
                    }
                }
            };
            out.push(EventRestoreResult {
                id: copy.id,
                account: copy.account,
                calendar: copy.book,
                outcome,
            });
        }
        Ok(out)
    }

    /// Whether the event of `copy` is already on the server, so putting it
    /// back would make it twice: `Exists` (the copy is dropped),
    /// `Unavailable` (not known) or `None` (it may be put back).
    async fn already_there(
        &self,
        cal: &WritableCalendar,
        copy: &crate::store::DeletedCopy,
    ) -> Result<Option<EventRestoreOutcome>> {
        let (account, id) = (copy.account, copy.id);
        // The copy a move kept: when the event reached the other calendar,
        // putting it back would make the same event twice (review H1).
        match self.moved_copy_arrived(account, id).await? {
            Some(false) => {}
            Some(true) => {
                self.db()
                    .call(move |s| s.remove_deleted_event(account, id))
                    .await?;
                return Ok(Some(EventRestoreOutcome::Exists));
            }
            None => return Ok(Some(EventRestoreOutcome::Unavailable)),
        }
        // One changed day of a series: while that day is still in the
        // series (its delete got no answer and did not happen), putting the
        // copy back would show it twice. The copy is then dropped.
        let origin = self
            .db()
            .read(move |s| s.deleted_event_origin(account, id))
            .await?;
        if let Some((series_href, day_key, frame)) = origin {
            if !crate::dav::is_inside(&path_key(&series_href), &path_key(&cal.href)) {
                return Ok(Some(EventRestoreOutcome::CalendarGone));
            }
            match self
                .day_still_there(cal, &series_href, day_key, frame)
                .await?
            {
                Some(false) => {}
                Some(true) => {
                    self.db()
                        .call(move |s| s.remove_deleted_event(account, id))
                        .await?;
                    return Ok(Some(EventRestoreOutcome::Exists));
                }
                None => return Ok(Some(EventRestoreOutcome::Unavailable)),
            }
        }
        Ok(None)
    }

    async fn restore_event(
        &self,
        copy: &crate::store::DeletedCopy,
        gate: &SendGate,
    ) -> Result<EventRestoreOutcome> {
        // The copy's own calendar, on its account and host, and its place
        // inside that calendar.
        let cal = match self.writable_cal(copy.book).await {
            Ok(cal)
                if !cal.read_only
                    && cal.host == copy.host
                    && cal.account == copy.account
                    && crate::dav::is_inside(&path_key(&copy.href), &path_key(&cal.href)) =>
            {
                cal
            }
            _ => return Ok(EventRestoreOutcome::CalendarGone),
        };
        let (account, id) = (copy.account, copy.id);
        if let Some(outcome) = self.already_there(&cal, copy).await? {
            return Ok(outcome);
        }
        // The account's meeting put back: the calendar server invites
        // everyone again.
        let told = self.people_of(copy).await?;
        if !gate.check(told) {
            return Err(over_sending_limits());
        }
        let put = self
            .put_item(
                &cal,
                &copy.href,
                copy.raw.clone(),
                Condition::IfNoneMatchAny,
            )
            .await?;
        match put {
            Put::Done { fetched, etag } => {
                gate.count(told);
                // Put back on the server: everything after is best effort,
                // so the answer is always `Restored` (and audited).
                let item = fetched.unwrap_or_else(|| Fetched {
                    href: copy.href.clone(),
                    key: path_key(&copy.href),
                    etag,
                    body: copy.raw.clone(),
                });
                let kept = match self.store_item(&cal, item).await {
                    Ok(kept) => kept,
                    Err(err) => {
                        tracing::info!(
                            owner = %self.owner,
                            account = %cal.account,
                            error = %err,
                            "a restored event could not be stored here"
                        );
                        false
                    }
                };
                if let Err(err) = self
                    .db()
                    .call(move |s| s.remove_deleted_event(account, id))
                    .await
                {
                    tracing::info!(
                        owner = %self.owner,
                        account = %cal.account,
                        error = %err,
                        "a restored event's copy is still under Recently Deleted"
                    );
                }
                let event = if kept {
                    self.restored_event(&cal, copy).await
                } else {
                    None
                };
                Ok(EventRestoreOutcome::Restored(event))
            }
            Put::Changed(_) => Ok(EventRestoreOutcome::Exists),
            Put::Gone => Ok(EventRestoreOutcome::CalendarGone),
        }
    }

    /// The id here of the event put back from `copy` (best effort).
    async fn restored_event(
        &self,
        cal: &WritableCalendar,
        copy: &crate::store::DeletedCopy,
    ) -> Option<CalendarEventId> {
        let raw = copy.raw.clone();
        let key = blocking(move || edit::main_key(&raw)).await.ok()??;
        let owner = self.owner.clone();
        let href_key = path_key(&copy.href);
        let cal_id = cal.id;
        self.db()
            .read(move |s| s.calendar_event_by_key(&owner, cal_id, &href_key, &key))
            .await
            .ok()?
    }

    /// Whether the series item at `series_href` of `cal` on the server
    /// still holds the day `day_key`: as a changed day, or (`frame`, a day
    /// the series' rule made when it was removed) as a day its rule still
    /// makes and does not leave out. `None` when that cannot be told (no
    /// answer, or an item that cannot be read).
    async fn day_still_there(
        &self,
        cal: &WritableCalendar,
        series_href: &str,
        day_key: String,
        frame: Option<i64>,
    ) -> Result<Option<bool>> {
        let key = path_key(series_href);
        let fetched = self
            .in_session(cal.account, &cal.host, async |session: &mut DavSession| {
                Ok(sync::fetch(
                    session,
                    DavKind::Calendar,
                    &cal.href,
                    &[series_href.to_owned()],
                )
                .await
                .map(|batch| {
                    batch
                        .items
                        .into_iter()
                        .find(|item| path_key(&item.href) == key)
                }))
            })
            .await?;
        match fetched {
            Err(err) => {
                tracing::info!(
                    owner = %self.owner,
                    account = %cal.account,
                    error = %err,
                    "a series could not be read before putting one of its days back"
                );
                Ok(None)
            }
            // The series is gone: the day is too.
            Ok(None) => Ok(Some(false)),
            Ok(Some(item)) => {
                blocking(move || {
                    let changed = edit::holds_event(&item.body, &day_key);
                    match (changed, frame) {
                        (Some(false), Some(frame)) => edit::main_key(&item.body).and_then(|key| {
                            if edit::override_at(&item.body, &key, frame).is_some() {
                                return Some(true);
                            }
                            let rows = crate::calendar::event::index_rows(&item.body).ok()?;
                            let data = rows.into_iter().find(|r| r.key == key)?.data;
                            Some(open_occurrence(&data, frame))
                        }),
                        (changed, _) => changed,
                    }
                })
                .await
            }
        }
    }

    /// [`OwnerHandle::calendar_settings`](crate::OwnerHandle::calendar_settings).
    pub(crate) async fn calendar_settings(&self) -> Result<CalendarSettings> {
        let owner = self.owner.clone();
        let saved = self.db().read(move |s| s.calendar_settings(&owner)).await?;
        Ok(saved
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default())
    }

    /// [`OwnerHandle::set_calendar_settings`](crate::OwnerHandle::set_calendar_settings).
    pub(crate) async fn set_calendar_settings(
        &self,
        settings: CalendarSettings,
    ) -> Result<std::result::Result<CalendarSettings, Vec<FieldProblem>>> {
        let problems = settings.problems();
        if !problems.is_empty() {
            return Ok(Err(problems));
        }
        let json = serde_json::to_string(&settings)
            .map_err(|_| Error::Internal("settings cannot be written".into()))?;
        let owner = self.owner.clone();
        let at = unix_now();
        self.db()
            .call(move |s| s.set_calendar_settings(&owner, &json, at))
            .await?;
        Ok(Ok(settings))
    }

    /// [`OwnerHandle::calendar_reminders`](crate::OwnerHandle::calendar_reminders).
    ///
    /// Bounded like the views: one of the owner's and the engine's few
    /// range turns, only rows with a reminder (or a snooze) and not ended,
    /// one query for the states, one work budget for the whole poll, shared
    /// fairly between the rows ([`reminders_due`]).
    pub(crate) async fn calendar_reminders(
        &self,
        from: i64,
        to: i64,
        time_zone: String,
    ) -> Result<Vec<Reminder>> {
        if to <= from {
            return Err(Error::invalid_config("to", "must be after from"));
        }
        if to - from > MAX_REMINDER_WINDOW {
            return Err(Error::invalid_config("to", "the window is too long"));
        }
        let viewer = viewer_zone(&time_zone)?;
        let own = self.own_addresses().await?;
        let visible = self.visible().await?;
        // Read-only calendars are left out: they are someone else's (shared with this
        // account), so their events do not remind anyone here.
        let names: HashMap<DavCollectionId, String> = self
            .calendars()
            .await?
            .accounts
            .into_iter()
            .flat_map(|a| a.calendars)
            .filter(|c| !c.read_only)
            .map(|c| (c.id, c.name))
            .collect();
        let _turn = RangeTurn::take(&self.engine.inner, &self.owner).await?;
        let owner = self.owner.clone();
        let now = unix_now();
        let window = (
            from.saturating_sub(MAX_ALARM_OFFSET),
            to.saturating_add(MAX_ALARM_OFFSET),
        );
        let (rows, states) = self
            .db()
            .read(move |s| {
                let rows = s.calendar_reminder_rows(
                    &owner,
                    &visible,
                    window,
                    now,
                    MAX_RANGE_EVENTS,
                    MAX_RANGE_BYTES,
                )?;
                let states = s.reminder_states(&owner)?;
                Ok((rows, states))
            })
            .await?;
        blocking(move || {
            reminders_due(
                &rows.rows,
                &states,
                &names,
                &own,
                (from, to),
                (now, RANGE_WORK),
                &viewer,
            )
        })
        .await
    }

    /// [`OwnerHandle::set_reminder_state`](crate::OwnerHandle::set_reminder_state).
    pub(crate) async fn set_reminder_state(
        &self,
        id: CalendarEventId,
        occurrence: i64,
        action: ReminderAction,
    ) -> Result<()> {
        let visible = self.visible().await?;
        let owner = self.owner.clone();
        let row = self
            .db()
            .read(move |s| s.calendar_event(&owner, &visible, id))
            .await?
            .ok_or_else(|| event_not_found(id))?;
        let now = unix_now();
        let state = match action {
            ReminderAction::Dismiss => ReminderState {
                dismissed: true,
                snoozed_until: None,
            },
            ReminderAction::Snooze(until) => {
                if until <= now || until > now + MAX_SNOOZE {
                    return Err(Error::invalid_config(
                        "until",
                        "must be within a week from now",
                    ));
                }
                ReminderState {
                    dismissed: false,
                    snoozed_until: Some(until),
                }
            }
        };
        let data = row.data.clone();
        let starts_at = blocking(move || occurrence_start(&data, occurrence))
            .await?
            .ok_or_else(|| Error::invalid_config("occurrence", "is not one of the event's"))?;
        let owner = self.owner.clone();
        self.db()
            .call(move |s| s.set_reminder_state(&owner, id, occurrence, starts_at, state, now))
            .await
    }
}

/// How a whole event is deleted: who is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct WholeDelete {
    /// `Schedule-Reply` (RFC 6638 8.1) on the `DELETE`, for an event
    /// the account is invited to.
    pub schedule_reply: Option<bool>,
    /// The account's meeting, nobody told: its attendees are marked
    /// `SCHEDULE-AGENT=NONE` first.
    pub silence: bool,
}

impl WholeDelete {
    pub(super) fn told(schedule_reply: Option<bool>) -> Self {
        Self {
            schedule_reply,
            silence: false,
        }
    }
}

/// How deleting one day of a series ended on the mail server.
enum DayAnswer {
    CopyNotKept,
    Unavailable(Option<i64>),
    Done {
        fetched: Option<Fetched>,
        etag: Option<String>,
        copy: Option<i64>,
    },
    Changed(Option<Fetched>),
    Gone(Option<i64>),
}

/// The reminders due in `[from, to)` of the index rows `rows` (with the
/// person's `states` and the shown, writable calendars' `names`), newest
/// first, at most [`MAX_REMINDERS`].
///
/// - Only the occurrences whose reminders can fall in the window are
///   expanded (from the event's own reminder offsets).
/// - The rows share `work` fairly: each gets an equal part of what is left
///   when its turn comes (a row that needs less, such as one without a
///   rule, leaves the rest to the rows after it). So a few costly rows can
///   never use up the work of the others: a row needing no more than
///   `work` / rows (a daily series, however old: its expansion jumps to
///   the window) always keeps its reminder; only a costly row's own
///   reminders may be cut.
/// - A dismissed reminder is left out; a snoozed one is due at its snooze's
///   end.
/// - A reminder of an occurrence that has ended by `now` is left out
///   (missed reminders are shown for events not over yet), so old ones
///   never take the place of the one due now; and when more than
///   [`MAX_REMINDERS`] are due the oldest are dropped.
fn reminders_due(
    rows: &[crate::store::RangeRow],
    states: &HashMap<(i64, i64), ReminderState>,
    names: &HashMap<DavCollectionId, String>,
    own: &HashMap<crate::model::AccountId, String>,
    (from, to): (i64, i64),
    (now, work): (i64, u64),
    viewer: &jiff::tz::TimeZone,
) -> Vec<Reminder> {
    let with_state: HashSet<i64> = states.keys().map(|(e, _)| *e).collect();
    // The rows that can remind at all (a reminder, or a snooze), read once.
    let wanted: Vec<(&crate::store::RangeRow, &String, Indexed, bool)> = rows
        .iter()
        .filter_map(|row| {
            let name = names.get(&row.calendar)?;
            let ev = serde_json::from_str::<Indexed>(&row.data).ok()?;
            // A meeting the account declined does not remind (round three).
            let mine: Vec<String> = own.get(&row.account).cloned().into_iter().collect();
            if ev.declined_by(&mine) {
                return None;
            }
            let has_state = with_state.contains(&row.id.0);
            (!ev.alarms.is_empty() || has_state).then_some((row, name, ev, has_state))
        })
        .collect();
    let mut pool = work;
    let mut rows_left = u64::try_from(wanted.len()).unwrap_or(u64::MAX);
    let mut out: Vec<Reminder> = Vec::new();
    for (row, name, ev, has_state) in wanted {
        let share = pool / rows_left.max(1);
        rows_left = rows_left.saturating_sub(1);
        let budget = Budget::new(share);
        // The starts whose reminders fall in the window; a snooze may end
        // at any time of the wide window.
        let earliest = ev.alarms.iter().copied().min().unwrap_or(0);
        let latest = ev.alarms.iter().copied().max().unwrap_or(0);
        let (mut start_from, mut start_to) = (
            from.saturating_sub(latest),
            to.saturating_sub(earliest).saturating_add(1),
        );
        if has_state {
            start_from = start_from.min(from.saturating_sub(MAX_ALARM_OFFSET));
            start_to = start_to.max(to.saturating_add(MAX_ALARM_OFFSET));
        }
        let (occs, _) = occurrences_within(&ev, start_from, start_to, viewer, 400, &budget);
        pool = pool.saturating_sub(share.saturating_sub(budget.left()));
        for o in occs {
            let state = states.get(&(row.id.0, o.key));
            if state.is_some_and(|s| s.dismissed) {
                continue;
            }
            let due = match state.and_then(|s| s.snoozed_until) {
                Some(until) => (until >= from && until < to).then_some((until, true)),
                None => ev
                    .alarms
                    .iter()
                    .map(|a| o.start.saturating_add(*a))
                    .filter(|at| *at >= from && *at < to)
                    .max()
                    .map(|at| (at, false)),
            };
            let Some((alarm_at, snoozed)) = due else {
                continue;
            };
            if !snoozed && o.end <= now && o.start < now {
                continue;
            }
            out.push(Reminder {
                event: row.id,
                occurrence: o.key,
                calendar: row.calendar,
                calendar_name: name.clone(),
                summary: ev.summary.clone(),
                location: ev.location.clone(),
                start: o.start,
                end: o.end,
                all_day: o.days.is_some(),
                start_date: o.days.map(|d| crate::calendar::event::day_text(d.0)),
                alarm_at,
                snoozed,
            });
        }
    }
    out.sort_by(|a, b| {
        b.alarm_at
            .cmp(&a.alarm_at)
            .then(a.event.0.cmp(&b.event.0))
            .then(a.occurrence.cmp(&b.occurrence))
    });
    out.truncate(MAX_REMINDERS);
    out
}

/// The problem of an item larger than WeMailIt writes.
fn too_large() -> FieldProblem {
    FieldProblem {
        field: "description".to_owned(),
        code: "item_too_large",
        message: "This event is larger than WeMailIt saves. Shorten the notes.".to_owned(),
    }
}

#[cfg(test)]
mod reminder_share_tests {
    use super::*;
    use crate::model::AccountId;

    /// 2026-11-20 08:50:00Z.
    const T: i64 = 1_795_164_600;

    fn row(id: i64, raw: &str) -> crate::store::RangeRow {
        let rows = crate::calendar::event::index_rows(raw.as_bytes()).unwrap();
        crate::store::RangeRow {
            id: CalendarEventId(id),
            calendar: DavCollectionId(1),
            account: AccountId(1),
            read_only: false,
            data: rows[0].data.clone(),
        }
    }

    fn daily(uid: &str, start: &str, end: &str) -> String {
        format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:test\r\nBEGIN:VEVENT\r\nUID:{uid}\r\n\
             DTSTAMP:20260101T000000Z\r\nSUMMARY:{uid}\r\nDTSTART:{start}\r\nDTEND:{end}\r\n\
             RRULE:FREQ=DAILY\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT5M\r\n\
             END:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        )
    }

    #[test]
    fn costly_rows_never_take_the_work_of_an_old_daily_series() {
        // Twenty newer series of 300-day events (each expands about 300
        // days around the window), then a daily stand-up started in 2015,
        // last (rows come newest first).
        let mut rows: Vec<crate::store::RangeRow> = (0..20)
            .map(|n| {
                row(
                    n + 10,
                    &daily(&format!("long-{n}"), "20260101T080000Z", "20261028T080000Z"),
                )
            })
            .collect();
        rows.push(row(
            1,
            &daily("standup", "20150105T090000Z", "20150105T091500Z"),
        ));
        let names = HashMap::from([(DavCollectionId(1), "Work".to_owned())]);
        let utc = jiff::tz::TimeZone::UTC;
        let due = |work: u64| {
            reminders_due(
                &rows,
                &HashMap::new(),
                &names,
                &HashMap::new(),
                (T, T + 3600),
                (T, work),
                &utc,
            )
        };
        // With plenty of work: only the stand-up is due (08:55 for 09:00).
        let all = due(RANGE_WORK);
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all[0].event, CalendarEventId(1));
        assert_eq!(all[0].alarm_at, T + 300);
        // With work for about ten of the costly rows: the stand-up still
        // reminds (a shared budget spent in row order would have lost it).
        let tight = due(3000);
        assert_eq!(tight.len(), 1, "{tight:?}");
        assert_eq!(tight[0].event, CalendarEventId(1));
        // The costly rows really need more than that.
        let budget = Budget::new(3000);
        let ev: Indexed = serde_json::from_str(&rows[0].data).unwrap();
        for _ in 0..12 {
            occurrences_within(&ev, T, T + 3600, &utc, 400, &budget);
        }
        assert!(budget.spent());
    }
}
