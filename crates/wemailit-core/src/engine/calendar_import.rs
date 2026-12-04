//! Importing a calendar file (calendar-next.html, view 5, decision 15; the
//! rules are in [`crate::calendar::subscribe`] and the reading in
//! [`crate::calendar::file`]).
//!
//! - **Read first, shown, then added**: the file is read in full (at most
//!   5 MB and 2,000 events) and kept for this person only, for
//!   [`IMPORT_KEEP_SECS`]; the window shows what would happen and then asks
//!   for the events in batches of at most [`MAX_IMPORT_BATCH`], so each
//!   request stays short.
//! - **Only into a writable calendar** of an account the scope sees.
//! - **Never twice**: an event whose identity (`UID`) is already in the
//!   calendar chosen is skipped, checked again right before each is added;
//!   and each is written at an address made from a digest of its identity
//!   with `If-None-Match: *`, so a retry after a lost answer, or two imports
//!   of one file at once, find it there (`412`: already there) instead of
//!   adding it twice.
//! - **Stops at the first failure**: when the calendar server fails one
//!   event (no answer, an error), the rest of the request are not tried
//!   (`not_tried`), so a server that is down is not asked 50 times.
//! - **Nobody is told**: each event is added as the person's own, without
//!   organizer and attendees, e-mail reminders or `METHOD`
//!   ([`transfer::copy_as_own`]), checked once more with the strictest
//!   reading there is ([`file::safe_to_send`]), and never over something
//!   already at its address (`If-None-Match: *`).
//! - **Bounded in memory**: at most [`MAX_PENDING_PER_OWNER`] files per
//!   person and [`MAX_PENDING_ENGINE_WIDE`] and [`MAX_PENDING_BYTES`] in
//!   the engine (the oldest go first).
//! - An imported event is an ordinary event of its calendar: deleting it
//!   puts it under Recently Deleted, as any other.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use super::calendar_write::{blocking, member_href, Put};
use super::contacts::unix_now;
use super::Scope;
use crate::calendar::file::{self, FileItem, ItemFacts};
use crate::calendar::subscribe::{
    FeedProblem, ImportAdded, ImportEvent, ImportPreview, ImportResult, ImportState,
    IMPORT_KEEP_SECS, MAX_FILE_NAME_CHARS, MAX_IMPORT_BATCH,
};
use crate::calendar::transfer;
use crate::dav::client::Condition;
use crate::error::{Error, Result};
use crate::model::DavCollectionId;
use crate::store::WritableCalendar;

/// Files kept for an import per person (the oldest is dropped).
pub const MAX_PENDING_PER_OWNER: usize = 2;
/// Files kept for an import in the whole engine (the oldest is dropped).
pub const MAX_PENDING_ENGINE_WIDE: usize = 32;
/// Bytes of the items of the files kept for an import in the whole engine
/// (the oldest are dropped).
pub const MAX_PENDING_BYTES: usize = 64 * 1024 * 1024;
/// The prefix of the name an imported event is written under.
const IMPORT_HREF_PREFIX: &str = "wemailit-import-";

/// The calendar chosen cannot take events.
const TARGET_READ_ONLY: &str = "The calendar you chose is read-only for this account, so nothing \
                                can be added to it. Choose another calendar";

/// One event identity asked for: its raw item and what was read of it.
type AskedItem = (Vec<u8>, ItemFacts);

/// A file read for an import, kept for its person.
#[derive(Debug)]
pub(crate) struct PendingImport {
    token: String,
    made: Instant,
    file_name: String,
    items: Vec<FileItem>,
    facts: Vec<ItemFacts>,
    left_out: u32,
}

impl PendingImport {
    fn fresh(&self) -> bool {
        self.made.elapsed() < Duration::from_secs(IMPORT_KEEP_SECS.unsigned_abs())
    }

    /// Bytes it keeps (its items).
    fn bytes(&self) -> usize {
        self.items.iter().map(|i| i.raw.len() + i.uid.len()).sum()
    }
}

/// The name (before `.ics`) an imported event of identity `uid` is written
/// under in a calendar: the same for every import of it.
fn import_name(uid: &str) -> String {
    format!(
        "{IMPORT_HREF_PREFIX}{}",
        super::calendar_subscribe::uid_digest(uid)
    )
}

/// The file read is no longer kept (30 minutes), was forgotten, or is
/// another person's: not found alike ("The calendar file was not found.").
fn gone() -> Error {
    Error::NotFound {
        what: "calendar file",
        id: 0,
    }
}

/// The preview of `p` for a calendar holding the event keys `keys`.
fn preview(
    token: &str,
    file_name: &str,
    calendar: DavCollectionId,
    items: &[FileItem],
    facts: &[ItemFacts],
    left_out: u32,
    keys: &HashSet<String>,
) -> ImportPreview {
    let events = items
        .iter()
        .zip(facts)
        .map(|(item, f)| ImportEvent {
            uid: item.uid.clone(),
            summary: f.summary.clone(),
            location: f.location.clone(),
            start: f.start,
            end: f.end,
            all_day: f.all_day,
            start_date: f.start_date.clone(),
            repeats: f.repeats,
            people: f.people,
            state: state_of(f, keys),
        })
        .collect();
    ImportPreview {
        token: token.to_owned(),
        file_name: file_name.to_owned(),
        calendar,
        events,
        left_out,
    }
}

fn state_of(f: &ItemFacts, keys: &HashSet<String>) -> ImportState {
    if f.keys.is_empty() {
        ImportState::Unreadable
    } else if f.keys.iter().any(|k| keys.contains(k)) {
        ImportState::AlreadyThere
    } else {
        ImportState::New
    }
}

/// A file name as shown (its last part, one plain line).
fn shown_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let clean = crate::contacts::vcard::clean_line(last, MAX_FILE_NAME_CHARS);
    let clean = clean.trim();
    if clean.is_empty() {
        "calendar.ics".to_owned()
    } else {
        clean.to_owned()
    }
}

impl Scope {
    /// A calendar of this person events can be added to.
    async fn import_target(&self, id: DavCollectionId) -> Result<WritableCalendar> {
        let cal = self.writable_cal(id).await?;
        if cal.read_only {
            return Err(Error::Refused(TARGET_READ_ONLY.into()));
        }
        Ok(cal)
    }

    /// The event keys stored in calendar `cal` now.
    async fn keys_of(&self, cal: DavCollectionId) -> Result<HashSet<String>> {
        self.db().read(move |s| s.calendar_event_keys(cal)).await
    }

    /// [`OwnerHandle::read_calendar_file`](crate::OwnerHandle::read_calendar_file).
    pub(crate) async fn read_calendar_file(
        &self,
        file_name: String,
        raw: Vec<u8>,
        calendar: DavCollectionId,
    ) -> Result<ImportPreview> {
        let cal = self.import_target(calendar).await?;
        if raw.len() > file::MAX_FILE_BYTES {
            return Err(Error::Refused(FeedProblem::TooLarge.reason().into()));
        }
        let (read, facts) = self
            .read_import_file(raw)
            .await?
            .map_err(|p| Error::Refused(p.reason().into()))?;
        let keys = self.keys_of(cal.id).await?;
        let token = crate::contacts::edit::new_uid()?;
        let file_name = shown_name(&file_name);
        let shown = preview(
            &token,
            &file_name,
            cal.id,
            &read.items,
            &facts,
            read.left_out,
            &keys,
        );
        let pending = PendingImport {
            token,
            made: Instant::now(),
            file_name,
            items: read.items,
            facts,
            left_out: read.left_out,
        };
        let mut all = self
            .inner()
            .imports
            .lock()
            .map_err(|_| Error::Internal("import lock poisoned".into()))?;
        for list in all.values_mut() {
            list.retain(PendingImport::fresh);
        }
        all.retain(|_, l| !l.is_empty());
        let mine = all.entry(self.owner.clone()).or_default();
        while mine.len() >= MAX_PENDING_PER_OWNER {
            mine.remove(0);
        }
        mine.push(pending);
        // Engine-wide: the oldest file of whoever keeps the most bytes goes
        // first, so one person's large files push out their own before
        // anyone else's (security recheck N4).
        loop {
            let total: usize = all.values().map(Vec::len).sum();
            let bytes: usize = all.values().flatten().map(PendingImport::bytes).sum();
            if total <= MAX_PENDING_ENGINE_WIDE && (bytes <= MAX_PENDING_BYTES || total <= 1) {
                break;
            }
            let largest = all
                .iter()
                .filter_map(|(o, l)| {
                    let first = l.first()?;
                    let held: usize = l.iter().map(PendingImport::bytes).sum();
                    Some((o.clone(), held, first.made))
                })
                .max_by(|a, b| a.1.cmp(&b.1).then(b.2.cmp(&a.2)))
                .map(|(o, ..)| o);
            match largest {
                Some(o) => {
                    if let Some(l) = all.get_mut(&o) {
                        l.remove(0);
                    }
                    all.retain(|_, l| !l.is_empty());
                }
                None => break,
            }
        }
        Ok(shown)
    }

    /// Runs `f` on this person's file `token`, if it is still kept.
    fn with_pending<T>(&self, token: &str, f: impl FnOnce(&PendingImport) -> T) -> Result<T> {
        let all = self
            .inner()
            .imports
            .lock()
            .map_err(|_| Error::Internal("import lock poisoned".into()))?;
        all.get(&self.owner)
            .and_then(|l| l.iter().find(|p| p.token == token && p.fresh()))
            .map(f)
            .ok_or_else(gone)
    }

    /// [`OwnerHandle::preview_calendar_import`](crate::OwnerHandle::preview_calendar_import).
    pub(crate) async fn preview_calendar_import(
        &self,
        token: String,
        calendar: DavCollectionId,
    ) -> Result<ImportPreview> {
        let cal = self.import_target(calendar).await?;
        let keys = self.keys_of(cal.id).await?;
        self.with_pending(&token, |p| {
            preview(
                &p.token,
                &p.file_name,
                cal.id,
                &p.items,
                &p.facts,
                p.left_out,
                &keys,
            )
        })
    }

    /// [`OwnerHandle::import_calendar_events`](crate::OwnerHandle::import_calendar_events).
    pub(crate) async fn import_calendar_events(
        &self,
        token: String,
        calendar: DavCollectionId,
        uids: Vec<String>,
    ) -> Result<ImportAdded> {
        if uids.len() > MAX_IMPORT_BATCH {
            return Err(Error::invalid_config(
                "uids",
                "at most 50 events are imported in one request",
            ));
        }
        let cal = self.import_target(calendar).await?;
        // The items asked for, in the order asked (unknown ones are
        // unreadable: never in this file).
        let asked: Vec<(String, Option<AskedItem>)> = self.with_pending(&token, |p| {
            uids.iter()
                .map(|u| {
                    let found = p
                        .items
                        .iter()
                        .zip(&p.facts)
                        .find(|(i, _)| &i.uid == u)
                        .map(|(i, f)| (i.raw.clone(), f.clone()));
                    (u.clone(), found)
                })
                .collect()
        })?;
        let mut keys = self.keys_of(cal.id).await?;
        let mut results = Vec::with_capacity(asked.len());
        let mut problem: Option<String> = None;
        let mut done: HashSet<String> = HashSet::new();
        for (uid, found) in asked {
            if problem.is_some() {
                // Stopped at the first failure: the rest wait for Try Again.
                results.push((uid, ImportResult::NotTried));
                continue;
            }
            let Some((raw, facts)) = found else {
                results.push((uid, ImportResult::Unreadable));
                continue;
            };
            if !done.insert(uid.clone()) {
                results.push((uid, ImportResult::AlreadyThere));
                continue;
            }
            match state_of(&facts, &keys) {
                ImportState::Unreadable => {
                    results.push((uid, ImportResult::Unreadable));
                    continue;
                }
                ImportState::AlreadyThere => {
                    results.push((uid, ImportResult::AlreadyThere));
                    continue;
                }
                ImportState::New => {}
            }
            match self.add_one(&cal, &raw, &uid).await {
                Ok(result) => {
                    if result == ImportResult::Added {
                        keys.extend(facts.keys.iter().cloned());
                    }
                    results.push((uid, result));
                }
                Err(err) => {
                    problem = Some(self.client_error(&err).message);
                    results.push((uid, ImportResult::Failed));
                }
            }
        }
        let added = results
            .iter()
            .filter(|(_, r)| *r == ImportResult::Added)
            .count();
        tracing::info!(
            owner = %self.owner,
            account = %cal.account,
            calendar = cal.id.0,
            added,
            asked = results.len(),
            "calendar file events imported"
        );
        Ok(ImportAdded { results, problem })
    }

    /// Adds one event identity of a file to `cal` as the person's own.
    async fn add_one(&self, cal: &WritableCalendar, raw: &[u8], uid: &str) -> Result<ImportResult> {
        let now = unix_now();
        let (raw, item_uid) = (raw.to_vec(), uid.to_owned());
        let Some(body) = blocking(move || {
            transfer::copy_as_own(&raw, &item_uid, now, None)
                .ok()
                .filter(|body| file::safe_to_send(body))
        })
        .await?
        else {
            return Ok(ImportResult::Unreadable);
        };
        let href = member_href(&cal.href, &import_name(uid));
        let key = crate::calendar::event::event_key(Some(uid), None);
        match self
            .put_item(cal, &href, body.clone(), Condition::IfNoneMatchAny)
            .await?
        {
            Put::Done { fetched, etag } => {
                // Not stored here now: the next sync brings it.
                let _ = self
                    .store_written(cal, &href, fetched, etag, body, key)
                    .await;
                Ok(ImportResult::Added)
            }
            // Something is at this event's own address already (an earlier
            // import of it whose answer was lost, or one running at the
            // same time): never written over, and it is there.
            Put::Changed(_) => Ok(ImportResult::AlreadyThere),
            Put::Gone => Err(Error::NotFound {
                what: "calendar",
                id: cal.id.0,
            }),
        }
    }

    /// [`OwnerHandle::forget_calendar_import`](crate::OwnerHandle::forget_calendar_import).
    // An operation of the handle, as every other (the handle awaits it).
    #[allow(clippy::unused_async, clippy::unused_async_trait_impl)]
    pub(crate) async fn forget_calendar_import(&self, token: String) -> Result<()> {
        let mut all = self
            .inner()
            .imports
            .lock()
            .map_err(|_| Error::Internal("import lock poisoned".into()))?;
        let mut found = false;
        if let Some(l) = all.get_mut(&self.owner) {
            let before = l.len();
            l.retain(|p| p.token != token);
            found = l.len() != before;
        }
        all.retain(|_, l| !l.is_empty());
        // Another person's file, like one never read or forgotten already,
        // is not found.
        if found {
            Ok(())
        } else {
            Err(gone())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_name_is_shown_as_its_last_part() {
        assert_eq!(shown_name("C:\\Users\\x\\team.ics"), "team.ics");
        assert_eq!(shown_name("/tmp/a/b.ics"), "b.ics");
        assert_eq!(shown_name("  "), "calendar.ics");
        assert!(shown_name(&"a".repeat(500)).chars().count() <= MAX_FILE_NAME_CHARS);
    }

    #[test]
    fn duplicates_and_unreadable_items_are_skipped() {
        let f = |keys: &[&str]| ItemFacts {
            summary: String::new(),
            location: String::new(),
            start: 0,
            end: 0,
            all_day: false,
            start_date: None,
            repeats: false,
            people: 0,
            keys: keys.iter().map(|k| (*k).to_owned()).collect(),
        };
        let stored: HashSet<String> = ["k1".to_owned()].into();
        assert_eq!(
            state_of(&f(&["k1", "k2"]), &stored),
            ImportState::AlreadyThere
        );
        assert_eq!(state_of(&f(&["k3"]), &stored), ImportState::New);
        assert_eq!(state_of(&f(&[]), &stored), ImportState::Unreadable);
    }

    #[test]
    fn an_event_is_always_written_under_the_same_name() {
        assert_eq!(import_name("a@b"), import_name("a@b"));
        assert_ne!(import_name("a@b"), import_name("a@c"));
        assert!(import_name("a/../b").starts_with(IMPORT_HREF_PREFIX));
        assert_eq!(import_name("x").len(), IMPORT_HREF_PREFIX.len() + 32);
    }
}
