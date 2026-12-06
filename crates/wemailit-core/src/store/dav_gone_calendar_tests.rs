//! Calendars that discovery no longer lists (`gone_at`, migration 32,
//! [`crate::dav::GONE_KEEP_SECS`], the owner's decision of 2026-12-05) on
//! both back ends, as address books (`dav_gone_tests`): kept with their
//! events for 30 days but hidden from every reader (calendar lists, ranges,
//! details, search, reminders, export, writes, meetings), never synced,
//! written to or counted; listed again they come back with their id and
//! events (and are fetched afresh); gone more than 30 days, or past their
//! own limits, they are forgotten. Calendars subscribed by address keep
//! their own rule and never mix with this one. Removing the account removes
//! them as everything else.

use super::calendar::EventSearchPage;
use super::dav::{Cap, DavCaps, ItemIndex, NewItem, SyncEnd, SyncState};
use super::test_support::{on_postgres, test_store};
use super::*;
use crate::dav::discover::FoundCollection;
use crate::dav::{host_key, DavKind, GONE_KEEP_SECS, MAX_GONE_COLLECTIONS};
use crate::model::{CalendarEventId, DavCollectionId, Paging};

on_postgres!(
    a_gone_calendar_keeps_its_events_and_is_hidden_everywhere,
    a_calendar_listed_again_on_day_29_comes_back_with_its_id_and_events,
    the_30_day_cut_is_strict_for_calendars,
    discovery_forgets_calendars_gone_more_than_30_days_before_it_brings_any_back,
    a_gone_calendar_is_never_counted_toward_the_caps,
    gone_calendars_are_kept_within_their_own_limits_newest_first,
    gone_books_and_gone_calendars_are_bounded_apart,
    subscriptions_never_go_gone_and_keep_their_own_30_days,
    removing_or_re_pointing_the_account_removes_gone_calendars_too,
    another_owners_upkeep_never_forgets_my_gone_calendars,
);

const HOME: &str = "/dav/cal/";
const MAIL_HOST: &str = "mail.example.org";
const DAY: i64 = 86_400;

const BIG: Cap = Cap {
    items: u64::MAX,
    bytes: u64::MAX,
};

/// A meeting far ahead, with a reminder of its own.
const REVIEW: &[u8] = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:review\r\n\
DTSTAMP:20260101T000000Z\r\nDTSTART:20990105T090000Z\r\nDTEND:20990105T100000Z\r\n\
SUMMARY:Secret Review\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:Review\r\n\
TRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

/// A plain event.
fn event(uid: &str) -> Vec<u8> {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:{uid}\r\n\
         DTSTAMP:20260101T000000Z\r\nDTSTART:20990110T090000Z\r\nDURATION:PT1H\r\n\
         SUMMARY:{uid}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    )
    .into_bytes()
}

/// An item without any event (stored, never indexed).
const NO_EVENT: &[u8] = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nEND:VCALENDAR\r\n";

fn alice() -> OwnerId {
    OwnerId::new("alice").unwrap()
}

fn host() -> String {
    host_key(MAIL_HOST)
}

fn account(store: &mut Store, owner: &OwnerId) -> AccountId {
    store
        .insert_account(
            owner,
            &AccountConfig::mailcow("Ada", "ada@example.org", MAIL_HOST),
            u32::MAX,
        )
        .unwrap()
        .unwrap()
}

fn visible(id: AccountId) -> Vec<Visible> {
    vec![Visible {
        account: id,
        host: host(),
    }]
}

fn calendar(slug: &str) -> FoundCollection {
    let mut found = FoundCollection::for_tests(HOME, &format!("{HOME}{slug}/"));
    found.display_name = Some(slug.to_owned());
    found
}

/// A discovery of calendars listing `slugs`: the stored calendars after it.
fn discover(
    store: &mut Store,
    owner: &OwnerId,
    id: AccountId,
    slugs: &[&str],
    gone_cap: Cap,
) -> Vec<crate::dav::DavCollection> {
    let found: Vec<FoundCollection> = slugs.iter().map(|s| calendar(s)).collect();
    store
        .replace_dav_collections(owner, id, DavKind::Calendar, &host(), &found, gone_cap)
        .unwrap()
        .unwrap()
}

fn id_of(calendars: &[crate::dav::DavCollection], slug: &str) -> DavCollectionId {
    calendars
        .iter()
        .find(|c| c.href == format!("{HOME}{slug}/"))
        .unwrap()
        .id
}

fn caps(account: Cap) -> DavCaps {
    DavCaps::new(account, BIG)
}

fn href(slug: &str, name: &str) -> String {
    format!("{HOME}{slug}/{name}")
}

/// Stores `items` (file name, text) in calendar `cal` (at `slug`), each with
/// `ETag` `"e1"`; how many were stored (`None`: the calendar is not current).
fn put(
    store: &mut Store,
    owner: &OwnerId,
    id: AccountId,
    cal: DavCollectionId,
    slug: &str,
    items: &[(&str, Vec<u8>)],
    caps: DavCaps,
) -> Option<u32> {
    let hrefs: Vec<String> = items.iter().map(|(n, _)| href(slug, n)).collect();
    let indexes: Vec<ItemIndex> = items
        .iter()
        .map(|(_, raw)| ItemIndex::of(DavKind::Calendar, raw))
        .collect();
    let new: Vec<NewItem<'_>> = items
        .iter()
        .zip(&hrefs)
        .zip(&indexes)
        .map(|(((_, raw), href), index)| NewItem {
            href,
            key: href,
            etag: Some("\"e1\""),
            raw,
            index,
        })
        .collect();
    store
        .store_dav_items(owner, id, cal, &host(), &new, caps)
        .unwrap()
        .map(|s| s.stored)
}

/// Every event of the shown calendars of the account (index rows).
fn range(store: &Store, owner: &OwnerId, id: AccountId) -> Vec<(DavCollectionId, CalendarEventId)> {
    store
        .calendar_range(
            owner,
            &visible(id),
            i64::MIN / 2,
            i64::MAX / 2,
            1_000,
            1 << 20,
        )
        .unwrap()
        .rows
        .into_iter()
        .map(|r| (r.calendar, r.id))
        .collect()
}

fn event_rows(store: &Store, id: AccountId) -> i64 {
    store
        .conn
        .query_row(
            "SELECT COUNT(*) FROM calendar_events WHERE account_id = ?1",
            [id.0],
            |r| r.get(0),
        )
        .unwrap()
}

fn reminder_rows(store: &Store) -> i64 {
    store
        .conn
        .query_row("SELECT COUNT(*) FROM calendar_reminders", [], |r| r.get(0))
        .unwrap()
}

/// Personal (one event) and Team (the review, with a reminder, plus an
/// item without events), both listed: their ids and the review's id.
fn two_calendars(
    store: &mut Store,
    owner: &OwnerId,
    id: AccountId,
) -> (DavCollectionId, DavCollectionId, CalendarEventId) {
    let cals = discover(store, owner, id, &["personal", "team"], BIG);
    let (personal, team) = (id_of(&cals, "personal"), id_of(&cals, "team"));
    put(
        store,
        owner,
        id,
        personal,
        "personal",
        &[("dentist.ics", event("dentist"))],
        caps(BIG),
    );
    put(
        store,
        owner,
        id,
        team,
        "team",
        &[
            ("review.ics", REVIEW.to_vec()),
            ("empty.ics", NO_EVENT.to_vec()),
        ],
        caps(BIG),
    );
    let review = range(store, owner, id)
        .into_iter()
        .find(|(cal, _)| *cal == team)
        .unwrap()
        .1;
    (personal, team, review)
}

#[test]
#[allow(clippy::too_many_lines)] // every reader, one after another
fn a_gone_calendar_keeps_its_events_and_is_hidden_everywhere() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner);
    let (personal, team, review) = two_calendars(&mut store, &owner, id);
    let v = visible(id);
    let now = super::now();
    // A dismissed reminder of the review, kept with it.
    store
        .set_reminder_state(
            &owner,
            review,
            0,
            now + DAY,
            super::calendar_write::ReminderState {
                dismissed: true,
                snoozed_until: None,
            },
            now,
        )
        .unwrap();
    // Before: the review is everywhere.
    assert_eq!(range(&store, &owner, id).len(), 2);
    let review_key = store
        .calendar_events_of_item(&owner, team, &href("team", "review.ics"))
        .unwrap()[0]
        .1
        .clone();
    assert_eq!(
        store
            .calendar_reminder_rows(&owner, &v, (i64::MIN / 2, i64::MAX / 2), now, 100, 1 << 20)
            .unwrap()
            .rows
            .len(),
        1
    );

    // Team is no longer listed: kept, marked, its events still stored.
    let after = discover(&mut store, &owner, id, &["personal"], BIG);
    assert_eq!(after.iter().map(|c| c.id).collect::<Vec<_>>(), [personal]);
    assert!(store.gone_at(team).unwrap().is_some());
    assert!(store.gone_at(personal).unwrap().is_none());
    assert_eq!(store.dav_rows(id).unwrap(), (2, 3));
    assert_eq!(event_rows(&store, id), 2);
    assert_eq!(reminder_rows(&store), 1);

    // Lists of calendars and collections, counts.
    let cals = store.calendars(&owner, id, &host()).unwrap();
    assert_eq!(cals.iter().map(|c| c.id).collect::<Vec<_>>(), [personal]);
    assert_eq!(
        store
            .dav_collections(&owner, id, DavKind::Calendar)
            .unwrap()
            .iter()
            .map(|c| c.id)
            .collect::<Vec<_>>(),
        [personal]
    );
    assert!(store.dav_collection(&owner, team).unwrap().is_none());
    assert!(store.visible_calendar(&owner, &v, team).unwrap().is_none());
    assert_eq!(
        store
            .account_calendar_totals(&owner, id, &host())
            .unwrap()
            .0,
        1
    );
    // Ranges (the calendar views) and one event's details.
    assert_eq!(range(&store, &owner, id).len(), 1);
    assert!(range(&store, &owner, id)
        .iter()
        .all(|(c, _)| *c == personal));
    assert!(store.calendar_event(&owner, &v, review).unwrap().is_none());
    // Search.
    let page = EventSearchPage {
        from: i64::MIN / 2,
        to: i64::MAX / 2,
        after: 0,
        upper: None,
        limit: 100,
        max_bytes: 1 << 20,
    };
    let found = store.calendar_search_batch(&owner, &v, &page).unwrap();
    assert_eq!(found.rows.len(), 1);
    assert!(found.rows.iter().all(|r| r.calendar == personal));
    // Reminders: none from the gone calendar.
    assert!(store
        .calendar_reminder_rows(&owner, &v, (i64::MIN / 2, i64::MAX / 2), now, 100, 1 << 20)
        .unwrap()
        .rows
        .is_empty());
    // Export: the calendar is not found, and its pages give nothing.
    assert!(store
        .export_calendar_of(&owner, &v, team)
        .unwrap()
        .is_none());
    let wide = (i64::MIN / 2, i64::MAX / 2);
    assert_eq!(
        store
            .export_rows_page(team, id, wide, 0, 100)
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        store.export_unindexed_page(team, id, 0, 100).unwrap().len(),
        0
    );
    assert_eq!(store.export_items_page(team, id, 0, 100).unwrap().len(), 0);
    let item_ids: Vec<i64> = store
        .conn
        .query_map(
            "SELECT id FROM dav_items WHERE collection_id = ?1",
            [team.0],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(item_ids.len(), 2);
    assert_eq!(
        store.export_items_by_id(team, id, &item_ids).unwrap().len(),
        0
    );
    // Writes, busy times and meetings: not a calendar to write to, nor to
    // find an invitation's copy in.
    assert!(store.writable_calendar(&owner, &v, team).unwrap().is_none());
    assert!(store
        .writable_calendar_event(&owner, &v, review)
        .unwrap()
        .is_none());
    assert!(store
        .own_event_calendars(&owner, &v, id, 100)
        .unwrap()
        .iter()
        .all(|(c, _)| c.id == personal));
    assert_eq!(
        store
            .calendar_events_with_key(&owner, &v, id, &review_key, 10)
            .unwrap()
            .len(),
        0
    );
    assert!(store
        .calendar_event_by_key(&owner, team, &href("team", "review.ics"), &review_key)
        .unwrap()
        .is_none());
    assert_eq!(
        store
            .calendar_events_of_item(&owner, team, &href("team", "review.ics"))
            .unwrap()
            .len(),
        0
    );
    // An import's duplicate check sees nothing in it.
    assert!(store.calendar_event_keys(team).unwrap().is_empty());
    // The DAV items of the calendar.
    assert_eq!(
        store
            .dav_items(&owner, team, Paging::first(10))
            .unwrap()
            .len(),
        0
    );
    assert!(store.dav_item_etags(&owner, team).unwrap().is_empty());

    // Never shown, hidden, synced or written to.
    assert_eq!(
        store.set_calendar_shown(&owner, &v, team, false).unwrap(),
        None
    );
    assert!(!store.set_dav_collection_shown(&owner, team, true).unwrap());
    assert_eq!(
        put(
            &mut store,
            &owner,
            id,
            team,
            "team",
            &[("new.ics", event("new"))],
            caps(BIG)
        ),
        None
    );
    assert_eq!(
        store
            .begin_dav_full_sync(&owner, id, team, &host())
            .unwrap(),
        None
    );
    let end = SyncEnd {
        removed: &[href("team", "review.ics")],
        seen: &[],
        full_gen: None,
        state: SyncState::Complete {
            token: Some("t9"),
            ctag: None,
        },
    };
    assert_eq!(
        store
            .end_dav_round(&owner, id, team, &host(), &end)
            .unwrap(),
        None
    );
    assert!(!store
        .remove_dav_item(&owner, id, team, &host(), &href("team", "review.ics"))
        .unwrap());
    // Nothing was changed by any of it, the reminder state included.
    assert_eq!(store.dav_rows(id).unwrap(), (2, 3));
    assert_eq!(event_rows(&store, id), 2);
    assert_eq!(reminder_rows(&store), 1);
}

#[test]
fn a_calendar_listed_again_on_day_29_comes_back_with_its_id_and_events() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner);
    let (_, team, review) = two_calendars(&mut store, &owner, id);
    // Team was synced: a token and ctag stored, its items' ETags kept.
    let end = SyncEnd {
        removed: &[],
        seen: &[],
        full_gen: None,
        state: SyncState::Complete {
            token: Some("t1"),
            ctag: Some("c1"),
        },
    };
    store
        .end_dav_round(&owner, id, team, &host(), &end)
        .unwrap()
        .unwrap();

    discover(&mut store, &owner, id, &["personal"], BIG);
    let now = super::now();
    store.set_gone_at(team, now - 29 * DAY).unwrap();
    let back = discover(&mut store, &owner, id, &["personal", "team"], BIG);
    assert_eq!(id_of(&back, "team"), team, "the same id");
    assert_eq!(store.gone_at(team).unwrap(), None);
    let stored = store.dav_collection(&owner, team).unwrap().unwrap();
    assert!(stored.public.shown);
    // Fetched afresh at its next sync: no token, no ctag, no ETags.
    assert_eq!(stored.sync_token, None);
    assert_eq!(stored.ctag, None);
    assert!(!stored.full_pending);
    let etags = store.dav_item_etags(&owner, team).unwrap();
    assert_eq!(etags.len(), 2);
    assert!(etags.values().all(Option::is_none));
    // Its events are back at once, with their ids, the reminder too.
    let v = visible(id);
    let row = store.calendar_event(&owner, &v, review).unwrap().unwrap();
    assert_eq!(row.calendar, team);
    assert_eq!(range(&store, &owner, id).len(), 2);
    assert_eq!(
        store
            .calendar_reminder_rows(&owner, &v, (i64::MIN / 2, i64::MAX / 2), now, 100, 1 << 20)
            .unwrap()
            .rows
            .len(),
        1
    );
    assert!(store
        .export_calendar_of(&owner, &v, team)
        .unwrap()
        .is_some());
    // Without its ETag an event is not written over blindly until the sync.
    assert_eq!(
        store
            .writable_calendar_event(&owner, &v, review)
            .unwrap()
            .unwrap()
            .etag,
        None
    );
    // And it syncs and is written to again.
    assert!(store
        .begin_dav_full_sync(&owner, id, team, &host())
        .unwrap()
        .is_some());
}

#[test]
fn the_30_day_cut_is_strict_for_calendars() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner);
    let (_, team, review) = two_calendars(&mut store, &owner, id);
    let now = super::now();
    store
        .set_reminder_state(
            &owner,
            review,
            0,
            now + DAY,
            super::calendar_write::ReminderState {
                dismissed: true,
                snoozed_until: None,
            },
            now,
        )
        .unwrap();
    discover(&mut store, &owner, id, &["personal"], BIG);
    let went = now - 5;
    store.set_gone_at(team, went).unwrap();

    // Exactly 30 days later: still kept.
    assert_eq!(
        store
            .forget_gone_collections(&owner, DavKind::Calendar, went + GONE_KEEP_SECS)
            .unwrap(),
        0
    );
    assert_eq!(store.gone_at(team).unwrap(), Some(went));
    assert_eq!(store.dav_rows(id).unwrap(), (2, 3));
    // The address book upkeep never forgets a calendar.
    assert_eq!(
        store
            .forget_gone_collections(&owner, DavKind::Contacts, went + GONE_KEEP_SECS + 1)
            .unwrap(),
        0
    );
    assert_eq!(store.gone_at(team).unwrap(), Some(went));
    // One second more: forgotten with its events and their reminder states.
    assert_eq!(
        store
            .forget_gone_collections(&owner, DavKind::Calendar, went + GONE_KEEP_SECS + 1)
            .unwrap(),
        1
    );
    assert!(store.gone_at(team).is_err(), "no such row");
    assert_eq!(store.dav_rows(id).unwrap(), (1, 1));
    assert_eq!(event_rows(&store, id), 1);
    assert_eq!(reminder_rows(&store), 0);
    // The running totals still agree with the items.
    for (_, totals, counted) in store.dav_totals().unwrap() {
        assert_eq!(totals, counted);
    }
}

#[test]
fn discovery_forgets_calendars_gone_more_than_30_days_before_it_brings_any_back() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner);
    let (_, team, review) = two_calendars(&mut store, &owner, id);
    discover(&mut store, &owner, id, &["personal"], BIG);
    store
        .set_gone_at(team, super::now() - GONE_KEEP_SECS - DAY)
        .unwrap();
    // Listed again after 31 days: a new, empty calendar; the old copy is
    // gone.
    let cals = discover(&mut store, &owner, id, &["personal", "team"], BIG);
    let new_team = id_of(&cals, "team");
    assert_ne!(new_team, team);
    assert!(store.gone_at(team).is_err());
    assert!(store
        .calendar_event(&owner, &visible(id), review)
        .unwrap()
        .is_none());
    assert_eq!(store.dav_rows(id).unwrap(), (2, 1));
    assert_eq!(event_rows(&store, id), 1);
}

#[test]
fn a_gone_calendar_is_never_counted_toward_the_caps() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner);
    let cals = discover(&mut store, &owner, id, &["personal", "team"], BIG);
    let (personal, team) = (id_of(&cals, "personal"), id_of(&cals, "team"));
    let two = Cap {
        items: 2,
        bytes: u64::MAX,
    };
    let items = [("a.ics", event("a")), ("b.ics", event("b"))];
    assert_eq!(
        put(&mut store, &owner, id, team, "team", &items, caps(two)),
        Some(2)
    );
    // The account is full while Team is listed.
    assert!(store
        .dav_cap_full(&owner, id, personal, caps(two))
        .unwrap()
        .is_some());
    discover(&mut store, &owner, id, &["personal"], BIG);
    // Gone, it counts for nothing: Personal takes two events.
    assert_eq!(
        store.dav_cap_full(&owner, id, personal, caps(two)).unwrap(),
        None
    );
    assert_eq!(
        put(
            &mut store,
            &owner,
            id,
            personal,
            "personal",
            &items,
            caps(two)
        ),
        Some(2)
    );
    // Back, it counts again (and is kept: nothing is dropped for the cap).
    discover(&mut store, &owner, id, &["personal", "team"], BIG);
    assert!(store
        .dav_cap_full(&owner, id, personal, caps(two))
        .unwrap()
        .is_some());
    assert_eq!(store.dav_rows(id).unwrap(), (2, 4));
}

#[test]
fn gone_calendars_are_kept_within_their_own_limits_newest_first() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner);
    let cals = discover(&mut store, &owner, id, &["a", "b", "c", "d"], BIG);
    for slug in ["a", "b", "c", "d"] {
        let cal = id_of(&cals, slug);
        put(
            &mut store,
            &owner,
            id,
            cal,
            slug,
            &[("x.ics", event(slug))],
            caps(BIG),
        );
    }
    let one_calendar = Cap {
        items: 1,
        bytes: u64::MAX,
    };
    // A goes first, within the gone calendars' room.
    discover(&mut store, &owner, id, &["b", "c", "d"], one_calendar);
    assert!(store.gone_at(id_of(&cals, "a")).unwrap().is_some());
    // B and C go later, together: the latest kept (C, the higher id), the
    // older ones forgotten (B, and A before it), with their events.
    discover(&mut store, &owner, id, &["d"], one_calendar);
    assert!(store.gone_at(id_of(&cals, "c")).unwrap().is_some());
    assert!(store.gone_at(id_of(&cals, "b")).is_err());
    assert!(store.gone_at(id_of(&cals, "a")).is_err());
    assert_eq!(store.dav_rows(id).unwrap(), (2, 2));
    assert_eq!(event_rows(&store, id), 2);

    // At most MAX_GONE_COLLECTIONS gone calendars, whatever their size.
    let mut store = test_store();
    let id = account(&mut store, &owner);
    let slugs: Vec<String> = (0..=MAX_GONE_COLLECTIONS)
        .map(|n| format!("c{n:03}"))
        .collect();
    let refs: Vec<&str> = slugs.iter().map(String::as_str).collect();
    let cals = discover(&mut store, &owner, id, &refs, BIG);
    assert_eq!(cals.len(), MAX_GONE_COLLECTIONS + 1);
    let first = cals[0].id;
    discover(&mut store, &owner, id, &[], BIG);
    assert_eq!(
        store.dav_rows(id).unwrap().0,
        i64::try_from(MAX_GONE_COLLECTIONS).unwrap()
    );
    assert!(store.gone_at(first).is_err(), "the lowest id goes first");
}

#[test]
fn gone_books_and_gone_calendars_are_bounded_apart() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner);
    // A gone address book.
    let mut book = FoundCollection::for_tests("/dav/card/", "/dav/card/team/");
    book.components = Vec::new();
    let books = store
        .replace_dav_collections(&owner, id, DavKind::Contacts, &host(), &[book], BIG)
        .unwrap()
        .unwrap();
    let book_id = books[0].id;
    store
        .replace_dav_collections(&owner, id, DavKind::Contacts, &host(), &[], BIG)
        .unwrap()
        .unwrap();
    assert!(store.gone_at(book_id).unwrap().is_some());
    // A calendar goes with no room at all for gone calendars: it is
    // forgotten at once, the gone book is untouched.
    let cals = discover(&mut store, &owner, id, &["work"], BIG);
    let work = id_of(&cals, "work");
    put(
        &mut store,
        &owner,
        id,
        work,
        "work",
        &[("x.ics", event("x"))],
        caps(BIG),
    );
    let none = Cap { items: 0, bytes: 0 };
    discover(&mut store, &owner, id, &[], none);
    assert!(store.gone_at(work).is_err());
    assert!(store.gone_at(book_id).unwrap().is_some());
    // Old enough: the calendar upkeep leaves the book; the book upkeep
    // takes it.
    store
        .set_gone_at(book_id, super::now() - GONE_KEEP_SECS - DAY)
        .unwrap();
    assert_eq!(
        store
            .forget_gone_collections(&owner, DavKind::Calendar, super::now())
            .unwrap(),
        0
    );
    assert!(store.gone_at(book_id).unwrap().is_some());
    assert_eq!(
        store
            .forget_gone_collections(&owner, DavKind::Contacts, super::now())
            .unwrap(),
        1
    );
}

/// Makes a subscription of `owner`'s account `id` named `token`.
fn subscribe(store: &mut Store, owner: &OwnerId, id: AccountId, token: &str) -> DavCollectionId {
    let host = host();
    store
        .create_subscription(
            owner,
            &NewSubscription {
                account: id,
                host: &host,
                name: token,
                address: "v1.sealed",
                feed_host: "feed.example.org",
                refresh: crate::calendar::subscribe::Refresh::Daily,
                token,
            },
        )
        .unwrap()
        .unwrap()
}

#[test]
fn subscriptions_never_go_gone_and_keep_their_own_30_days() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner);
    let (_, team, _) = two_calendars(&mut store, &owner, id);
    let shown = subscribe(&mut store, &owner, id, "holidays");
    let removed = subscribe(&mut store, &owner, id, "sports");
    assert!(store.remove_subscription(&owner, removed).unwrap());

    // A discovery that lists nothing: the mail server's calendars go, the
    // subscriptions are not the mail server's and stay as they were.
    discover(&mut store, &owner, id, &[], BIG);
    assert!(store.gone_at(team).unwrap().is_some());
    assert_eq!(store.gone_at(shown).unwrap(), None);
    assert_eq!(store.gone_at(removed).unwrap(), None);
    let listed: Vec<DavCollectionId> = store
        .calendars(&owner, id, &host())
        .unwrap()
        .iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(listed, [shown], "the subscription is still listed");
    let v = visible(id);
    assert!(store.subscription(&owner, &v, shown).unwrap().is_some());
    assert_eq!(
        store
            .removed_subscriptions(&owner, &v, super::now())
            .unwrap()
            .len(),
        1
    );

    // Gone calendars past 30 days are forgotten; the removed subscription,
    // on its own clock (removed today), is not.
    store
        .set_gone_at(team, super::now() - GONE_KEEP_SECS - DAY)
        .unwrap();
    assert_eq!(
        store
            .forget_gone_collections(&owner, DavKind::Calendar, super::now())
            .unwrap(),
        1
    );
    assert!(store.subscription(&owner, &v, removed).unwrap().is_some());
    assert!(store.subscription(&owner, &v, shown).unwrap().is_some());

    // The subscription rule forgets the removed subscription after its own
    // 30 days and never touches a gone calendar.
    let cals = discover(&mut store, &owner, id, &["personal"], BIG);
    let personal = id_of(&cals, "personal");
    discover(&mut store, &owner, id, &[], BIG);
    assert!(store.gone_at(personal).unwrap().is_some());
    store.age_removed_subscription(removed, 31).unwrap();
    assert_eq!(
        store
            .forget_expired_removed_subscriptions(&owner, super::now())
            .unwrap(),
        1
    );
    assert!(store.subscription(&owner, &v, removed).unwrap().is_none());
    assert!(store.gone_at(personal).unwrap().is_some());
    assert!(store.subscription(&owner, &v, shown).unwrap().is_some());
}

#[test]
fn removing_or_re_pointing_the_account_removes_gone_calendars_too() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner);
    two_calendars(&mut store, &owner, id);
    discover(&mut store, &owner, id, &["personal"], BIG);
    assert_eq!(store.dav_rows(id).unwrap(), (2, 3));
    assert!(store.delete_account(&owner, id).unwrap());
    assert_eq!(store.dav_rows(id).unwrap(), (0, 0));
    assert_eq!(event_rows(&store, id), 0);

    // Another mail host: every calendar of the old one goes, gone ones too.
    let id = account(&mut store, &owner);
    two_calendars(&mut store, &owner, id);
    discover(&mut store, &owner, id, &["personal"], BIG);
    let mut config = AccountConfig::mailcow("Ada", "ada@example.org", "imap.example.net");
    config.imap.host = "imap.example.net".into();
    store
        .update_account_servers(&owner, id, &config, None)
        .unwrap();
    assert_eq!(store.dav_rows(id).unwrap(), (0, 0));
    assert_eq!(event_rows(&store, id), 0);
}

#[test]
fn another_owners_upkeep_never_forgets_my_gone_calendars() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner);
    let (_, team, review) = two_calendars(&mut store, &owner, id);
    discover(&mut store, &owner, id, &["personal"], BIG);
    let went = super::now() - GONE_KEEP_SECS - DAY;
    store.set_gone_at(team, went).unwrap();
    let bob = OwnerId::new("bob").unwrap();
    let bobs = account(&mut store, &bob);
    // Bob's upkeep and Bob's discovery leave Alice's gone calendar.
    assert_eq!(
        store
            .forget_gone_collections(&bob, DavKind::Calendar, super::now())
            .unwrap(),
        0
    );
    discover(&mut store, &bob, bobs, &[], BIG);
    assert_eq!(store.gone_at(team).unwrap(), Some(went));
    // Bob never reads it, listed or not: not his.
    assert!(store
        .calendar_event(&bob, &visible(id), review)
        .unwrap()
        .is_none());
    assert_eq!(store.calendars(&bob, id, &host()).unwrap().len(), 0);
    // Alice's discovery cannot be done for her account by Bob.
    assert!(store
        .replace_dav_collections(&bob, id, DavKind::Calendar, &host(), &[], BIG)
        .unwrap()
        .is_none());
    assert_eq!(
        store
            .forget_gone_collections(&owner, DavKind::Calendar, super::now())
            .unwrap(),
        1
    );
}
