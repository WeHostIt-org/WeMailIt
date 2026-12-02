//! "This One And All After It" (calendar-next.html): a series split in two
//! at one of its occurrences (the text work is
//! [`crate::calendar::edit::split_series`]).
//!
//! - **The new series first.** It is written (`If-None-Match: *`), read
//!   back and compared with what was sent ([`transfer::same_copy`]); only
//!   then is the original ended before the day (`If-Match` the version
//!   read). A refusal or no answer at either step never touches the other.
//! - **Recorded first**, as a move ([`super`]): the split is in
//!   `calendar_transfers` (its `way` names the day, so no new field)
//!   before anything is sent, so one that ends half done, whose outcome is
//!   not known, or that the program stopped between its steps is shown with
//!   its choices (Half Done).
//! - **Nothing is lost.** A copy of the series as it was is kept under
//!   Recently Deleted first, hidden while the split runs, dropped once the
//!   split is done or nothing changed, and kept (to put back) while it is
//!   half done.
//! - **Never a meeting.** A series with people would get a new identity:
//!   the calendar server would send new invitations for it and changes for
//!   the old one. It is not split (the same rule as moves: a meeting is
//!   never copied and removed); the person is told why.
//! - **The first day is the whole series**: it is changed as All Events In
//!   The Series.

use super::{blocking, found, refused, Place, Put, Reread};
use crate::calendar::edit::{self, Applied, EventFields, NotEditable};
use crate::calendar::meeting::{over_sending_limits, SendGate};
use crate::calendar::transfer::{
    self, HalfDone, OpenTransfer, SeriesSplit, TransferChoice, TransferResolved,
};
use crate::calendar::write::{EventWrite, MAX_EVENT_ITEM_BYTES};
use crate::dav::client::Condition;
use crate::dav::path_key;
use crate::engine::contacts::unix_now;
use crate::engine::Scope;
use crate::error::{Error, Result};
use crate::model::CalendarEventId;
use crate::store::{DeletedEventFacts, KeptCopy, NewTransfer, TransferRow, WritableEvent};

/// A meeting is not split (said with the choice, and if asked anyway).
pub const SPLIT_MEETING: &str = "This series has people invited. Splitting it would make a new \
                                 series, and the calendar server would send them new invitations \
                                 and changes, so WeMailIt does not split meetings. Change only \
                                 this one or all events in the series instead. Nothing was changed";
/// Something is at the new series' (random) address.
const SPLIT_NAME_TAKEN: &str = "Something with the same name is already in this calendar. \
                                Nothing was changed; try again";

/// What a split is about, for the steps after the record.
struct Splitting<'a> {
    e: &'a WritableEvent,
    /// The recorded split.
    t: i64,
    /// The new series' address and event key.
    href: String,
    key: String,
    summary: String,
    started_at: i64,
    occurrence: i64,
    /// The series as it was, under Recently Deleted.
    copy: i64,
    /// The sending limits, and the people the new series tells.
    gate: SendGate,
    told: u32,
}

/// The original series as read again, against the split (review M2: only
/// the end this split sent counts as done).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Orig {
    /// It still has days from the split on.
    Holds,
    /// It ends before the day, as this split sent it.
    Ours,
    /// It has no days from the split on, but is not what this split sent
    /// (another split, or another app, ended or changed it).
    Other,
    /// Not known.
    Unknown,
}

impl Orig {
    /// Whether the days from the split on may still be the original's, as
    /// [`Place::of`] reads its source: only this split's end counts as
    /// "no longer there"; another end may leave them twice.
    fn holds(self) -> Option<bool> {
        match self {
            Self::Holds | Self::Other => Some(true),
            Self::Ours => Some(false),
            Self::Unknown => None,
        }
    }
}

impl Scope {
    /// [`OwnerHandle::split_calendar_series`](crate::OwnerHandle::split_calendar_series).
    ///
    /// `base` must be what the series reads as now (as for an update);
    /// `fields` are the new series' (its times from `occurrence` on).
    #[allow(clippy::too_many_lines)] // the checks, the record and the copy
    pub(crate) async fn split_calendar_series(
        &self,
        id: CalendarEventId,
        occurrence: i64,
        revision: String,
        base: EventFields,
        fields: EventFields,
        gate: SendGate,
    ) -> Result<SeriesSplit> {
        let e = self.writable_event(id).await?;
        if e.calendar.read_only {
            return Err(refused(NotEditable::ReadOnlyCalendar));
        }
        let Some(etag) = e.etag.clone() else {
            return Err(refused(NotEditable::NoVersion));
        };
        if etag != revision {
            return Ok(SeriesSplit::Changed(Some(Box::new(
                self.editor_for(e, None).await?,
            ))));
        }
        if e.raw.len() > MAX_EVENT_ITEM_BYTES {
            return Err(refused(NotEditable::TooLarge));
        }
        let own = self.own_address(e.calendar.account).await?;
        let (raw, key, own_text) = (e.raw.clone(), e.event_key.clone(), own.clone());
        let (meeting, first) = blocking(move || {
            (
                transfer::is_meeting(&raw, &own_text),
                edit::series_start(&raw, &key),
            )
        })
        .await?;
        if meeting {
            return Err(Error::Refused(SPLIT_MEETING.into()));
        }
        if first == Some(occurrence) {
            // The first day: the whole series.
            let write = self
                .update_calendar_event(id, None, revision, base, fields, gate)
                .await?;
            return Ok(match write {
                EventWrite::Saved { event, .. } => SeriesSplit::Split { event },
                EventWrite::Changed(current) => SeriesSplit::Changed(current),
                EventWrite::Gone => SeriesSplit::Gone,
                EventWrite::Invalid(problems) => SeriesSplit::Invalid(problems),
            });
        }
        let uid = crate::contacts::edit::new_uid()?;
        let now = unix_now();
        let (raw, key, own_text, new_uid) =
            (e.raw.clone(), e.event_key.clone(), own.clone(), uid.clone());
        let (split, stored, new) = blocking(move || {
            let split = edit::split_series(&raw, &key, occurrence, &new_uid, now, &own_text)?;
            let stored = edit::editor(&raw, &key, &own_text)?;
            let new = edit::editor(&split.new_series, &split.new_key, &own_text)?;
            Ok::<_, NotEditable>((split, stored, new))
        })
        .await?
        .map_err(refused)?;
        let base = base.normalized();
        if base != stored.fields {
            // Not what the series reads as: never written over.
            return Ok(SeriesSplit::Changed(Some(Box::new(
                self.editor_for(e, None).await?,
            ))));
        }
        let fields = edit::split_fields(&base, &fields.normalized(), &new.fields);
        let mut problems = edit::check(Some(&new), &fields);
        problems.extend(edit::check_attendees(Some(&new), &fields, &own));
        if !problems.is_empty() {
            return Ok(SeriesSplit::Invalid(problems));
        }
        // The people the new series invites (a series with people is not
        // split, so only the ones added): through the sending limits, as
        // for an update.
        let told = edit::people_told(&new.fields, &fields, 0);
        let (series, new_key, own_text) = (split.new_series.clone(), split.new_key.clone(), own);
        let body = blocking(move || edit::apply(&series, &new_key, &new, &fields, now, &own_text))
            .await?
            .map_err(refused)?;
        let body = match body {
            Applied::Changed(body) => body,
            Applied::Unchanged => split.new_series.clone(),
        };
        if body.len() > MAX_EVENT_ITEM_BYTES || split.shortened.len() > MAX_EVENT_ITEM_BYTES {
            return Err(refused(NotEditable::TooLarge));
        }
        if !gate.check(told) {
            return Err(over_sending_limits());
        }
        // Recorded before anything is sent, with the copy of the series as
        // it was (hidden while the split runs).
        let raw = e.raw.clone();
        let (summary, start, all_day, start_date) =
            blocking(move || edit::summary_of(&raw)).await?;
        let facts = DeletedEventFacts {
            summary,
            start,
            all_day,
            start_date,
        };
        let href = super::super::calendar_write::member_href(&e.calendar.href, &uid);
        let started_at = unix_now();
        let owner = self.owner.clone();
        let (copy_of, record_href, sent, way) = (
            e.clone(),
            href.clone(),
            body.clone(),
            transfer::split_way(occurrence),
        );
        let summary = facts.summary.clone();
        let recorded = self
            .db()
            .call(move |s| {
                let cal = &copy_of.calendar;
                let Some(t) = s.start_transfer(
                    &owner,
                    &NewTransfer {
                        account: cal.account,
                        host: &cal.host,
                        from_calendar: cal.id,
                        from_href: &copy_of.href,
                        from_etag: copy_of.etag.as_deref().unwrap_or_default(),
                        event_key: &copy_of.event_key,
                        summary: &facts.summary,
                        to_account: cal.account,
                        to_host: &cal.host,
                        to_calendar: cal.id,
                        to_href: &record_href,
                        sent: &sent,
                        way: &way,
                        boot: super::boot(),
                    },
                    started_at,
                )?
                else {
                    return Ok(None);
                };
                let kept = s.keep_deleted_event(&owner, &copy_of, &facts, started_at)?;
                if let KeptCopy::Kept(copy) = kept {
                    s.set_transfer_copy(cal.account, t, Some(copy))?;
                    return Ok(Some((t, Some(copy))));
                }
                s.end_transfer(cal.account, t)?;
                Ok(Some((t, None)))
            })
            .await?;
        let (t, copy) =
            recorded.ok_or_else(|| super::super::calendar_write::event_not_found(id))?;
        let Some(copy) = copy else {
            return Ok(SeriesSplit::CopyNotKept);
        };
        let s = Splitting {
            e: &e,
            t,
            href,
            key: split.new_key.clone(),
            summary,
            started_at,
            occurrence,
            copy,
            gate,
            told,
        };
        let answer = self.split_steps(&s, etag, body, split.shortened).await;
        // Only a half done split stays recorded, with its copy.
        if !matches!(answer, Ok(SeriesSplit::Half(_))) {
            self.drop_copy(&e.calendar, copy).await;
            self.end_transfer(&e.calendar, t).await;
        }
        answer
    }

    /// The new series written and checked, then the original ended.
    async fn split_steps(
        &self,
        s: &Splitting<'_>,
        etag: String,
        body: Vec<u8>,
        shortened: Vec<u8>,
    ) -> Result<SeriesSplit> {
        let cal = &s.e.calendar;
        let put = self
            .put_item(cal, &s.href, body.clone(), Condition::IfNoneMatchAny)
            .await;
        let (fetched, put_etag) = match put {
            Ok(Put::Done { fetched, etag }) => {
                s.gate.count(s.told);
                (fetched, etag)
            }
            Ok(Put::Changed(_)) => return Err(Error::Refused(SPLIT_NAME_TAKEN.into())),
            Ok(Put::Gone) => {
                return Err(Error::NotFound {
                    what: "calendar",
                    id: cal.id.0,
                })
            }
            // No answer: the calendar says whether the new series is there.
            // The original was not touched.
            Err(err) => {
                return match self.reread_at(cal, &s.href).await {
                    Reread::Missing => Err(err),
                    Reread::Found(item) => {
                        // Written after all: its invitations may be sent.
                        s.gate.count(s.told);
                        let (sent, got) = (body.clone(), item.body.clone());
                        let same = blocking(move || transfer::same_copy(&sent, &got)).await?;
                        let event = self
                            .store_written(cal, &s.href, Some(item), None, body, s.key.clone())
                            .await;
                        self.split_half(s, HalfDone::CopyUnanswered, Place::Both, event, same)
                            .await
                    }
                    Reread::Unknown => {
                        self.split_half(s, HalfDone::CopyUnanswered, Place::Unknown, None, false)
                            .await
                    }
                };
            }
        };
        let checked = match &fetched {
            Some(item) => {
                let (sent, got) = (body.clone(), item.body.clone());
                Some(blocking(move || transfer::same_copy(&sent, &got)).await?)
            }
            None => None,
        };
        let event = self
            .store_written(cal, &s.href, fetched, put_etag, body, s.key.clone())
            .await;
        match checked {
            None => {
                return self
                    .split_half(s, HalfDone::NotChecked, Place::Both, event, false)
                    .await
            }
            Some(false) => {
                return self
                    .split_half(s, HalfDone::CopyDiffers, Place::Both, event, false)
                    .await
            }
            Some(true) => {}
        }
        self.shorten(s, etag, shortened, event).await
    }

    /// The original ended before the day (`If-Match` the version read).
    #[allow(clippy::too_many_lines)] // every answer of the server, read by its meaning
    async fn shorten(
        &self,
        s: &Splitting<'_>,
        etag: String,
        shortened: Vec<u8>,
        event: Option<CalendarEventId>,
    ) -> Result<SeriesSplit> {
        let e = s.e;
        let cal = &e.calendar;
        let put = self
            .put_item(
                cal,
                &e.href,
                shortened.clone(),
                Condition::IfMatch(etag.clone()),
            )
            .await;
        match put {
            Ok(Put::Done { fetched, etag }) => {
                self.store_written(cal, &e.href, fetched, etag, shortened, e.event_key.clone())
                    .await;
                Ok(SeriesSplit::Split { event })
            }
            Ok(Put::Changed(fetched)) => {
                let orig = match fetched {
                    Some(item) => {
                        let orig = self
                            .original_now(&item.body, &e.event_key, s.occurrence, Some(&shortened))
                            .await;
                        self.store_written(
                            cal,
                            &e.href,
                            Some(item),
                            None,
                            Vec::new(),
                            e.event_key.clone(),
                        )
                        .await;
                        orig
                    }
                    None => Orig::Unknown,
                };
                if orig == Orig::Ours {
                    return Ok(SeriesSplit::Split { event });
                }
                // Ended (or changed) by something else: not this split.
                let place = Place::of(orig.holds(), Some(true));
                self.split_half(s, HalfDone::OriginalChanged, place, event, false)
                    .await
            }
            // Deleted or moved elsewhere meanwhile: not a split.
            Ok(Put::Gone) => {
                self.forget_item(cal, &e.href_key).await?;
                self.split_half(s, HalfDone::OriginalGone, Place::TargetOnly, event, false)
                    .await
            }
            // No answer: the original says whether it was ended.
            Err(err) => {
                tracing::info!(
                    owner = %self.owner,
                    account = %cal.account,
                    error = %err,
                    "ending a split series got no answer; it is read again"
                );
                match self.reread_at(cal, &e.href).await {
                    Reread::Found(item) => {
                        let unchanged = item.etag.as_deref() == Some(etag.as_str());
                        let orig = self
                            .original_now(&item.body, &e.event_key, s.occurrence, Some(&shortened))
                            .await;
                        // Done only when what is there is what this split
                        // sent (not another split's or app's end).
                        if !unchanged && orig == Orig::Ours {
                            self.store_written(
                                cal,
                                &e.href,
                                Some(item),
                                None,
                                Vec::new(),
                                e.event_key.clone(),
                            )
                            .await;
                            return Ok(SeriesSplit::Split { event });
                        }
                        let why = if unchanged {
                            HalfDone::RemovalUnanswered
                        } else {
                            HalfDone::OriginalChanged
                        };
                        let place = Place::of(orig.holds(), Some(true));
                        self.split_half(s, why, place, event, unchanged).await
                    }
                    Reread::Missing => {
                        self.forget_item(cal, &e.href_key).await?;
                        self.split_half(s, HalfDone::OriginalGone, Place::TargetOnly, event, false)
                            .await
                    }
                    Reread::Unknown => {
                        self.split_half(
                            s,
                            HalfDone::RemovalUnanswered,
                            Place::Unknown,
                            event,
                            false,
                        )
                        .await
                    }
                }
            }
        }
    }

    /// Whether the series `key` of item `raw` still has days from
    /// `occurrence` on (`None`: not known).
    async fn holds_now(&self, raw: &[u8], key: &str, occurrence: i64) -> Option<bool> {
        let (raw, key) = (raw.to_vec(), key.to_owned());
        blocking(move || edit::still_holds(&raw, &key, occurrence))
            .await
            .ok()
            .flatten()
    }

    /// What original `raw` (series `key`) reads as against a split at
    /// `occurrence` whose ended original is `shortened` (`None`: not known,
    /// so an ended one is not taken as this split's).
    async fn original_now(
        &self,
        raw: &[u8],
        key: &str,
        occurrence: i64,
        shortened: Option<&[u8]>,
    ) -> Orig {
        match self.holds_now(raw, key, occurrence).await {
            Some(true) => Orig::Holds,
            None => Orig::Unknown,
            Some(false) => {
                let Some(sent) = shortened else {
                    return Orig::Other;
                };
                let (sent, got) = (sent.to_vec(), raw.to_vec());
                match blocking(move || transfer::same_copy(&sent, &got)).await {
                    Ok(true) => Orig::Ours,
                    _ => Orig::Other,
                }
            }
        }
    }

    /// The split recorded as half done: `why`, `place` as read (the source
    /// is the original holding the days from the split on, the target the
    /// new series), and the answer.
    async fn split_half(
        &self,
        s: &Splitting<'_>,
        why: HalfDone,
        place: Place,
        event: Option<CalendarEventId>,
        can_remove: bool,
    ) -> Result<SeriesSplit> {
        let (account, t) = (s.e.calendar.account, s.t);
        self.db()
            .call(move |st| st.set_transfer_half(account, t, why.as_str()))
            .await?;
        Ok(SeriesSplit::Half(Box::new(OpenTransfer {
            id: s.t,
            account,
            from_calendar: s.e.calendar.id,
            to_calendar: s.e.calendar.id,
            summary: s.summary.clone(),
            why,
            place,
            original: matches!(place, Place::Both | Place::SourceOnly | Place::Unknown)
                .then_some(s.e.id),
            event,
            can_remove: can_remove && place == Place::Both,
            copy: Some(s.copy),
            started_at: s.started_at,
            split_at: Some(s.occurrence),
        })))
    }

    /// Recorded split `row` (at `at`) as it is now: the original and the
    /// new series read again.
    pub(super) async fn inspect_split(
        &self,
        row: &TransferRow,
        why: HalfDone,
        at: i64,
    ) -> OpenTransfer {
        let cal = self.writable_cal(row.from_calendar).await.ok();
        let (source, target) = match &cal {
            Some(cal) => (
                self.reread_at(cal, &row.from_href).await,
                self.reread_at(cal, &row.to_href).await,
            ),
            None => (Reread::Unknown, Reread::Unknown),
        };
        let (holds, why) = match &source {
            Reread::Found(item) => {
                let shortened = self.split_end_of(row, at).await;
                let orig = self
                    .original_now(&item.body, &row.event_key, at, shortened.as_deref())
                    .await;
                (orig.holds(), why)
            }
            // Gone: not this split's doing (its copy is under Recently
            // Deleted).
            Reread::Missing => (Some(false), HalfDone::OriginalGone),
            Reread::Unknown => (None, why),
        };
        let place = Place::of(holds, found(&target));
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
        let new_key = blocking({
            let sent = row.sent.clone();
            move || edit::main_key(&sent)
        })
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
        let event = match (&cal, target) {
            (Some(cal), Reread::Found(item)) => {
                self.store_written(cal, &row.to_href, Some(item), None, Vec::new(), new_key)
                    .await
            }
            _ => None,
        };
        let original = match (&cal, &source) {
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
            split_at: Some(at),
        }
    }

    /// The original as split `row` (at `at`) ends it: made again from its
    /// copy under Recently Deleted (`None`: no copy, or not one to split).
    async fn split_end_of(&self, row: &TransferRow, at: i64) -> Option<Vec<u8>> {
        let copy = row.deleted_copy?;
        let account = row.account;
        let raw = self
            .db()
            .call(move |s| s.deleted_event_raw(account, copy))
            .await
            .ok()
            .flatten()?;
        let own = self.own_address(row.account).await.ok()?;
        let key = row.event_key.clone();
        blocking(move || {
            edit::split_series(&raw, &key, at, "split", unix_now(), &own)
                .ok()
                .map(|s| s.shortened)
        })
        .await
        .ok()
        .flatten()
    }

    /// The person's choice for recorded split `row` (as read just now:
    /// `now`). Check Again finishes it when the original is found ended and
    /// the new series there; Finish The Split (`RemoveOriginal`) ends the
    /// original, only when it is still the version that was split and the
    /// new series is the one sent; Keep Both leaves both as they are.
    pub(super) async fn resolve_split(
        &self,
        row: &TransferRow,
        why: HalfDone,
        now: OpenTransfer,
        at: i64,
        choice: TransferChoice,
    ) -> Result<TransferResolved> {
        let done = TransferResolved::Split {
            account: row.account,
            calendar: row.from_calendar,
        };
        match choice {
            TransferChoice::Check => Ok(match now.place {
                // Done only when the original is there, ended as this split
                // sent it (`inspect_split`); a missing original is not a
                // split, and its copy stays to put back.
                Place::TargetOnly if now.original.is_some() => {
                    self.close_split(row, true).await?;
                    done
                }
                Place::SourceOnly => {
                    self.close_split(row, true).await?;
                    TransferResolved::Closed
                }
                _ => TransferResolved::Open(Box::new(now)),
            }),
            // Leave It As It Is: nothing written. The copy goes when the
            // original is there (whole, or ended); when it is missing it
            // stays under Recently Deleted to put back.
            TransferChoice::KeepBoth => {
                let original_there =
                    now.original.is_some() || matches!(now.place, Place::Both | Place::SourceOnly);
                self.close_split(row, original_there).await?;
                Ok(TransferResolved::Closed)
            }
            TransferChoice::RemoveOriginal => {
                let (true, Some(original)) = (now.can_remove, now.original) else {
                    return Ok(TransferResolved::Open(Box::new(now)));
                };
                let e = self.writable_event(original).await?;
                if e.etag.as_deref() != Some(row.from_etag.as_str()) {
                    let mut now = now;
                    now.can_remove = false;
                    return Ok(TransferResolved::Open(Box::new(now)));
                }
                let own = self.own_address(e.calendar.account).await?;
                let (raw, key) = (e.raw.clone(), e.event_key.clone());
                let stamp = unix_now();
                let shortened = blocking(move || {
                    edit::split_series(&raw, &key, at, "split", stamp, &own).map(|s| s.shortened)
                })
                .await?
                .map_err(refused)?;
                let put = self
                    .put_item(
                        &e.calendar,
                        &e.href,
                        shortened.clone(),
                        Condition::IfMatch(row.from_etag.clone()),
                    )
                    .await;
                match put {
                    Ok(Put::Done { fetched, etag }) => {
                        self.store_written(
                            &e.calendar,
                            &e.href,
                            fetched,
                            etag,
                            shortened,
                            e.event_key.clone(),
                        )
                        .await;
                        self.close_split(row, true).await?;
                        Ok(done)
                    }
                    Ok(Put::Changed(fetched)) => {
                        if let Some(item) = fetched {
                            let _ = self.store_item(&e.calendar, item).await;
                        }
                        let mut now = self.inspect_split(row, why, at).await;
                        now.can_remove = false;
                        Ok(TransferResolved::Open(Box::new(now)))
                    }
                    Ok(Put::Gone) => {
                        self.forget_item(&e.calendar, &path_key(&e.href)).await?;
                        Ok(TransferResolved::Open(Box::new(
                            self.inspect_split(row, why, at).await,
                        )))
                    }
                    Err(_) => {
                        let now = self.inspect_split(row, why, at).await;
                        if now.place == Place::TargetOnly && now.original.is_some() {
                            self.close_split(row, true).await?;
                            return Ok(done);
                        }
                        Ok(TransferResolved::Open(Box::new(now)))
                    }
                }
            }
        }
    }

    /// Forgets split `row`: its copy under Recently Deleted is dropped when
    /// `drop_copy`, else kept (and the split stays recorded, not shown, so
    /// putting it back still looks whether the series is there).
    async fn close_split(&self, row: &TransferRow, drop_copy: bool) -> Result<()> {
        if drop_copy || row.deleted_copy.is_none() {
            return self.close_transfer(row, true).await;
        }
        let (account, id) = (row.account, row.id);
        self.db()
            .call(move |s| s.set_transfer_kept(account, id))
            .await
    }
}
