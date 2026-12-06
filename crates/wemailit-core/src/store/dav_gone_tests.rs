//! Address books that discovery no longer lists (`gone_at`, migration 32,
//! [`crate::dav::GONE_BOOK_KEEP_SECS`]) on both back ends: kept with their
//! contacts for 30 days but hidden from every read, never synced, written to
//! or counted; listed again they come back with their id and contacts (and
//! are fetched afresh); gone more than 30 days they are forgotten. Calendars
//! are not kept. Removing the account removes them as everything else.

use super::dav::{Cap, DavCaps, ItemIndex, NewItem, SyncEnd, SyncState};
use super::test_support::{on_postgres, test_store};
use super::*;
use crate::contacts::{ContactShow, ContactSort, SenderQuery};
use crate::dav::discover::FoundCollection;
use crate::dav::{host_key, DavKind, GONE_BOOK_KEEP_SECS, MAX_GONE_BOOKS};
use crate::model::{DavCollectionId, DavItemId, Paging};

on_postgres!(
    a_gone_book_keeps_its_contacts_and_is_hidden_everywhere,
    a_book_listed_again_on_day_29_comes_back_with_its_id_and_contacts,
    the_30_day_cut_is_strict,
    discovery_forgets_books_gone_more_than_30_days_before_it_brings_any_back,
    a_gone_book_is_never_counted_toward_the_caps,
    gone_books_are_kept_within_their_own_limits_newest_first,
    a_calendar_no_longer_listed_is_still_dropped_at_once,
    removing_or_re_pointing_the_account_removes_gone_books_too,
    another_owners_upkeep_never_forgets_my_gone_books,
);

const HOME: &str = "/dav/card/";
const MAIL_HOST: &str = "mail.example.org";
const DAY: i64 = 86_400;

const BIG: Cap = Cap {
    items: u64::MAX,
    bytes: u64::MAX,
};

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

fn book(slug: &str) -> FoundCollection {
    let mut found = FoundCollection::for_tests(HOME, &format!("{HOME}{slug}/"));
    found.display_name = Some(slug.to_owned());
    found.components = Vec::new();
    found
}

/// A discovery of address books listing `slugs`: the stored books after it.
fn discover(
    store: &mut Store,
    owner: &OwnerId,
    id: AccountId,
    slugs: &[&str],
    gone_cap: Cap,
) -> Vec<crate::dav::DavCollection> {
    let found: Vec<FoundCollection> = slugs.iter().map(|s| book(s)).collect();
    store
        .replace_dav_collections(owner, id, DavKind::Contacts, &host(), &found, gone_cap)
        .unwrap()
        .unwrap()
}

fn id_of(books: &[crate::dav::DavCollection], slug: &str) -> DavCollectionId {
    books
        .iter()
        .find(|b| b.href == format!("{HOME}{slug}/"))
        .unwrap()
        .id
}

fn caps(account: Cap) -> DavCaps {
    DavCaps::new(account, BIG)
}

fn card(name: &str, email: &str) -> Vec<u8> {
    format!("BEGIN:VCARD\r\nVERSION:3.0\r\nFN:{name}\r\nEMAIL:{email}\r\nEND:VCARD\r\n")
        .into_bytes()
}

/// Stores `cards` (file name, card) in `book` (at `slug`), each with `ETag`
/// `"e1"`; how many were stored (`None`: the book is not current).
fn put(
    store: &mut Store,
    owner: &OwnerId,
    id: AccountId,
    book: DavCollectionId,
    slug: &str,
    cards: &[(&str, Vec<u8>)],
    caps: DavCaps,
) -> Option<u32> {
    let hrefs: Vec<String> = cards
        .iter()
        .map(|(n, _)| format!("{HOME}{slug}/{n}"))
        .collect();
    let indexes: Vec<ItemIndex> = cards
        .iter()
        .map(|(_, raw)| ItemIndex::of(DavKind::Contacts, raw))
        .collect();
    let items: Vec<NewItem<'_>> = cards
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
        .store_dav_items(owner, id, book, &host(), &items, caps)
        .unwrap()
        .map(|s| s.stored)
}

fn names(store: &Store, owner: &OwnerId, id: AccountId) -> Vec<String> {
    let mut out: Vec<String> = store
        .contacts(
            owner,
            &visible(id),
            None,
            ContactShow::All,
            "",
            ContactSort::FirstName,
            0,
            100,
        )
        .unwrap()
        .items
        .into_iter()
        .map(|c| c.name)
        .collect();
    out.sort();
    out
}

fn contact_id(store: &Store, owner: &OwnerId, id: AccountId, text: &str) -> DavItemId {
    store
        .contacts(
            owner,
            &visible(id),
            None,
            ContactShow::All,
            text,
            ContactSort::FirstName,
            0,
            10,
        )
        .unwrap()
        .items[0]
        .id
}

fn index_rows(store: &Store, id: AccountId) -> i64 {
    store
        .conn
        .query_row(
            "SELECT COUNT(*) FROM contact_index WHERE account_id = ?1",
            [id.0],
            |r| r.get(0),
        )
        .unwrap()
}

/// Personal (Mira) and Team (Carol and a list), both listed; Carol's id.
fn two_books(
    store: &mut Store,
    owner: &OwnerId,
    id: AccountId,
) -> (DavCollectionId, DavCollectionId, DavItemId) {
    let books = discover(store, owner, id, &["personal", "team"], BIG);
    let (personal, team) = (id_of(&books, "personal"), id_of(&books, "team"));
    put(
        store,
        owner,
        id,
        personal,
        "personal",
        &[("mira.vcf", card("Mira Okafor", "mira@okafor.example"))],
        caps(BIG),
    );
    put(
        store,
        owner,
        id,
        team,
        "team",
        &[
            ("carol.vcf", card("Carol Secret", "carol@example.net")),
            (
                "list.vcf",
                b"BEGIN:VCARD\r\nVERSION:4.0\r\nFN:Team List\r\nKIND:group\r\n\
                  MEMBER:mailto:carol@example.net\r\nEND:VCARD\r\n"
                    .to_vec(),
            ),
        ],
        caps(BIG),
    );
    let carol = contact_id(store, owner, id, "carol");
    (personal, team, carol)
}

#[test]
#[allow(clippy::too_many_lines)] // every reader, one after another
fn a_gone_book_keeps_its_contacts_and_is_hidden_everywhere() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner);
    let (personal, team, carol) = two_books(&mut store, &owner, id);
    let list = contact_id(&store, &owner, id, "team list");
    store
        .record_recent(
            &owner,
            id,
            &[("carol@example.net".to_owned(), Some("Carol".to_owned()))],
            100,
        )
        .unwrap();
    assert_eq!(
        names(&store, &owner, id),
        ["Carol Secret", "Mira Okafor", "Team List"]
    );
    // Completion offers Carol as a contact, not as Recently Written To.
    let before = store.complete(&owner, &visible(id), "carol", 10).unwrap();
    assert_eq!(before.contacts.len(), 1);
    assert_eq!(before.recent.len(), 0);

    // Team is no longer listed: kept, marked, its contacts still stored.
    let after = discover(&mut store, &owner, id, &["personal"], BIG);
    assert_eq!(after.iter().map(|b| b.id).collect::<Vec<_>>(), [personal]);
    assert!(store.gone_at(team).unwrap().is_some());
    assert!(store.gone_at(personal).unwrap().is_none());
    assert_eq!(store.dav_rows(id).unwrap(), (2, 3));
    assert_eq!(index_rows(&store, id), 3);

    let v = visible(id);
    // Lists of books and collections, counts.
    let books = store.address_books(&owner, id, &host()).unwrap();
    assert_eq!(books.iter().map(|b| b.id).collect::<Vec<_>>(), [personal]);
    assert_eq!(
        store
            .dav_collections(&owner, id, DavKind::Contacts)
            .unwrap()
            .iter()
            .map(|b| b.id)
            .collect::<Vec<_>>(),
        [personal]
    );
    assert!(store.dav_collection(&owner, team).unwrap().is_none());
    assert_eq!(store.account_contacts(&owner, id, &host()).unwrap().0, 1);
    // Listing and search, of all books and of that book.
    assert_eq!(names(&store, &owner, id), ["Mira Okafor"]);
    let in_team = store
        .contacts(
            &owner,
            &v,
            Some(team),
            ContactShow::All,
            "",
            ContactSort::FirstName,
            0,
            10,
        )
        .unwrap();
    assert_eq!(in_team.total, 0);
    // One contact, its summary, its card for writing, its lists.
    assert!(store.contact(&owner, &v, carol).unwrap().is_none());
    assert!(store.contact(&owner, &v, list).unwrap().is_none());
    assert!(store
        .contact_summaries(&owner, &v, &[carol, list])
        .unwrap()
        .is_empty());
    assert!(store.writable_contact(&owner, &v, carol).unwrap().is_none());
    assert!(store.contact_lists(&owner, &v, carol).unwrap().is_none());
    // As recipients: not the owner's to name.
    assert_eq!(
        store
            .recipients(&owner, &v, &[list], 100)
            .unwrap()
            .unwrap_err(),
        list
    );
    // Export of the contacts, and of the book.
    let (file, _) = store
        .contacts_export(&owner, &v, &[carol, list], 1 << 20)
        .unwrap()
        .unwrap();
    assert_eq!(file.count, 0);
    assert_eq!(
        store
            .book_export(&owner, team, 1 << 20)
            .unwrap()
            .unwrap()
            .count,
        0
    );
    // Completion: no contact, no list; Carol's address is Recently Written
    // To again, as when the book was dropped.
    let done = store.complete(&owner, &v, "carol", 10).unwrap();
    assert_eq!(done.contacts.len(), 0);
    assert_eq!(done.recent.len(), 1);
    assert_eq!(
        store.complete(&owner, &v, "team", 10).unwrap().lists.len(),
        0
    );
    // The sender check: not saved, no name clash.
    let checked = store
        .check_senders(
            &owner,
            &v,
            &[
                SenderQuery {
                    address: "carol@example.net".into(),
                    name: None,
                },
                SenderQuery {
                    address: "someone@else.example".into(),
                    name: Some("Carol Secret".into()),
                },
            ],
        )
        .unwrap();
    assert!(checked
        .iter()
        .all(|m| m.saved.is_none() && m.name_clash.is_none()));
    // Find Duplicates.
    let (people, total, books, _) = store.duplicate_people(&owner, id, &host(), 100).unwrap();
    assert_eq!((people.len(), total, books), (1, 1, 1));
    assert!(store
        .duplicate_people_near(&owner, id, &host(), carol)
        .unwrap()
        .is_empty());
    // The DAV items of the book.
    assert_eq!(
        store
            .dav_items(&owner, team, Paging::first(10))
            .unwrap()
            .len(),
        0
    );
    assert!(store.dav_item_etags(&owner, team).unwrap().is_empty());
    assert!(store
        .dav_item_id(&owner, team, &format!("{HOME}team/carol.vcf"))
        .unwrap()
        .is_none());

    // Never shown, synced or written to.
    assert!(!store.set_dav_collection_shown(&owner, team, true).unwrap());
    assert_eq!(
        put(
            &mut store,
            &owner,
            id,
            team,
            "team",
            &[("new.vcf", card("New One", "new@example.net"))],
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
        removed: &[format!("{HOME}team/carol.vcf")],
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
        .remove_dav_item(&owner, id, team, &host(), &format!("{HOME}team/carol.vcf"))
        .unwrap());
    // Nothing was changed by any of it.
    assert_eq!(store.dav_rows(id).unwrap(), (2, 3));
}

#[test]
fn a_book_listed_again_on_day_29_comes_back_with_its_id_and_contacts() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner);
    let (_, team, carol) = two_books(&mut store, &owner, id);
    // Team was synced: a token and ctag stored, its cards' ETags kept.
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
    // Hidden by the person: that choice is kept across its absence.
    store.set_dav_collection_shown(&owner, team, false).unwrap();

    discover(&mut store, &owner, id, &["personal"], BIG);
    let now = super::now();
    store.set_gone_at(team, now - 29 * DAY).unwrap();
    let back = discover(&mut store, &owner, id, &["personal", "team"], BIG);
    assert_eq!(id_of(&back, "team"), team, "the same id");
    assert_eq!(store.gone_at(team).unwrap(), None);
    let stored = store.dav_collection(&owner, team).unwrap().unwrap();
    assert!(!stored.public.shown, "the person's choice is kept");
    // Fetched afresh at its next sync: no token, no ctag, no ETags.
    assert_eq!(stored.sync_token, None);
    assert_eq!(stored.ctag, None);
    assert!(!stored.full_pending);
    let etags = store.dav_item_etags(&owner, team).unwrap();
    assert_eq!(etags.len(), 2);
    assert!(etags.values().all(Option::is_none));
    // Its contacts are back at once, with their ids.
    store.set_dav_collection_shown(&owner, team, true).unwrap();
    let v = visible(id);
    assert_eq!(
        store
            .contact(&owner, &v, carol)
            .unwrap()
            .unwrap()
            .summary
            .name,
        "Carol Secret"
    );
    assert_eq!(
        names(&store, &owner, id),
        ["Carol Secret", "Mira Okafor", "Team List"]
    );
    // And it syncs and is written to again.
    assert!(store
        .begin_dav_full_sync(&owner, id, team, &host())
        .unwrap()
        .is_some());
}

#[test]
fn the_30_day_cut_is_strict() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner);
    let (_, team, _) = two_books(&mut store, &owner, id);
    discover(&mut store, &owner, id, &["personal"], BIG);
    let went = super::now() - 5;
    store.set_gone_at(team, went).unwrap();

    // Exactly 30 days later: still kept.
    assert_eq!(
        store
            .forget_gone_books(&owner, went + GONE_BOOK_KEEP_SECS)
            .unwrap(),
        0
    );
    assert_eq!(store.gone_at(team).unwrap(), Some(went));
    assert_eq!(store.dav_rows(id).unwrap(), (2, 3));
    // One second more: forgotten with its contacts and their index.
    assert_eq!(
        store
            .forget_gone_books(&owner, went + GONE_BOOK_KEEP_SECS + 1)
            .unwrap(),
        1
    );
    assert!(store.gone_at(team).is_err(), "no such row");
    assert_eq!(store.dav_rows(id).unwrap(), (1, 1));
    assert_eq!(index_rows(&store, id), 1);
    let members: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM contact_members", [], |r| r.get(0))
        .unwrap();
    assert_eq!(members, 0);
    let emails: i64 = store
        .conn
        .query_row(
            "SELECT COUNT(*) FROM contact_emails WHERE account_id = ?1",
            [id.0],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(emails, 1);
    // The running totals still agree with the items.
    for (_, totals, counted) in store.dav_totals().unwrap() {
        assert_eq!(totals, counted);
    }
}

#[test]
fn discovery_forgets_books_gone_more_than_30_days_before_it_brings_any_back() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner);
    let (_, team, carol) = two_books(&mut store, &owner, id);
    discover(&mut store, &owner, id, &["personal"], BIG);
    store
        .set_gone_at(team, super::now() - GONE_BOOK_KEEP_SECS - DAY)
        .unwrap();
    // Listed again after 31 days: a new, empty book; the old copy is gone.
    let books = discover(&mut store, &owner, id, &["personal", "team"], BIG);
    let new_team = id_of(&books, "team");
    assert_ne!(new_team, team);
    assert!(store.gone_at(team).is_err());
    assert!(store
        .contact(&owner, &visible(id), carol)
        .unwrap()
        .is_none());
    assert_eq!(store.dav_rows(id).unwrap(), (2, 1));
}

#[test]
fn a_gone_book_is_never_counted_toward_the_caps() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner);
    let books = discover(&mut store, &owner, id, &["personal", "team"], BIG);
    let (personal, team) = (id_of(&books, "personal"), id_of(&books, "team"));
    let two = Cap {
        items: 2,
        bytes: u64::MAX,
    };
    let cards = [
        ("a.vcf", card("Ann One", "ann@example.net")),
        ("b.vcf", card("Bea Two", "bea@example.net")),
    ];
    assert_eq!(
        put(&mut store, &owner, id, team, "team", &cards, caps(two)),
        Some(2)
    );
    // The account is full while Team is listed.
    assert!(store
        .dav_cap_full(&owner, id, personal, caps(two))
        .unwrap()
        .is_some());
    discover(&mut store, &owner, id, &["personal"], BIG);
    // Gone, it counts for nothing: Personal takes two cards.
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
            &cards,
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
fn gone_books_are_kept_within_their_own_limits_newest_first() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner);
    let books = discover(&mut store, &owner, id, &["a", "b", "c", "d"], BIG);
    for slug in ["a", "b", "c", "d"] {
        let book = id_of(&books, slug);
        put(
            &mut store,
            &owner,
            id,
            book,
            slug,
            &[("x.vcf", card(&format!("Person {slug}"), "x@example.net"))],
            caps(BIG),
        );
    }
    let one_book = Cap {
        items: 1,
        bytes: u64::MAX,
    };
    // A goes first, within the gone books' room.
    discover(&mut store, &owner, id, &["b", "c", "d"], one_book);
    assert!(store.gone_at(id_of(&books, "a")).unwrap().is_some());
    // B and C go later, together: the latest kept (C, the higher id), the
    // older ones forgotten (B, and A before it).
    discover(&mut store, &owner, id, &["d"], one_book);
    assert!(store.gone_at(id_of(&books, "c")).unwrap().is_some());
    assert!(store.gone_at(id_of(&books, "b")).is_err());
    assert!(store.gone_at(id_of(&books, "a")).is_err());
    assert_eq!(store.dav_rows(id).unwrap(), (2, 2));

    // At most MAX_GONE_BOOKS gone books, whatever their size.
    let mut store = test_store();
    let id = account(&mut store, &owner);
    let slugs: Vec<String> = (0..=MAX_GONE_BOOKS).map(|n| format!("b{n:03}")).collect();
    let refs: Vec<&str> = slugs.iter().map(String::as_str).collect();
    let books = discover(&mut store, &owner, id, &refs, BIG);
    assert_eq!(books.len(), MAX_GONE_BOOKS + 1);
    let first = books[0].id;
    discover(&mut store, &owner, id, &[], BIG);
    assert_eq!(
        store.dav_rows(id).unwrap().0,
        i64::try_from(MAX_GONE_BOOKS).unwrap()
    );
    assert!(store.gone_at(first).is_err(), "the lowest id goes first");
}

#[test]
fn a_calendar_no_longer_listed_is_still_dropped_at_once() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner);
    let found = |slug: &str| FoundCollection::for_tests("/dav/cal/", &format!("/dav/cal/{slug}/"));
    let calendars = store
        .replace_dav_collections(
            &owner,
            id,
            DavKind::Calendar,
            &host(),
            &[found("work"), found("old")],
            BIG,
        )
        .unwrap()
        .unwrap();
    let old = calendars
        .iter()
        .find(|c| c.href.ends_with("/old/"))
        .unwrap()
        .id;
    store
        .replace_dav_collections(
            &owner,
            id,
            DavKind::Calendar,
            &host(),
            &[found("work")],
            BIG,
        )
        .unwrap()
        .unwrap();
    assert!(store.gone_at(old).is_err(), "dropped, not kept");
    assert_eq!(store.dav_rows(id).unwrap().0, 1);
}

#[test]
fn removing_or_re_pointing_the_account_removes_gone_books_too() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner);
    two_books(&mut store, &owner, id);
    discover(&mut store, &owner, id, &["personal"], BIG);
    assert_eq!(store.dav_rows(id).unwrap(), (2, 3));
    assert!(store.delete_account(&owner, id).unwrap());
    assert_eq!(store.dav_rows(id).unwrap(), (0, 0));
    assert_eq!(index_rows(&store, id), 0);

    // Another mail host: every book of the old one goes, gone ones too.
    let id = account(&mut store, &owner);
    two_books(&mut store, &owner, id);
    discover(&mut store, &owner, id, &["personal"], BIG);
    let mut config = AccountConfig::mailcow("Ada", "ada@example.org", "imap.example.net");
    config.imap.host = "imap.example.net".into();
    store
        .update_account_servers(&owner, id, &config, None)
        .unwrap();
    assert_eq!(store.dav_rows(id).unwrap(), (0, 0));
    assert_eq!(index_rows(&store, id), 0);
}

#[test]
fn another_owners_upkeep_never_forgets_my_gone_books() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner);
    let (_, team, _) = two_books(&mut store, &owner, id);
    discover(&mut store, &owner, id, &["personal"], BIG);
    let went = super::now() - GONE_BOOK_KEEP_SECS - DAY;
    store.set_gone_at(team, went).unwrap();
    let bob = OwnerId::new("bob").unwrap();
    assert_eq!(store.forget_gone_books(&bob, super::now()).unwrap(), 0);
    assert_eq!(store.gone_at(team).unwrap(), Some(went));
    assert_eq!(store.forget_gone_books(&owner, super::now()).unwrap(), 1);
}
