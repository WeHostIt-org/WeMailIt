//! Address books that discovery no longer lists, against the DAV fake
//! ([`crate::dav::GONE_BOOK_KEEP_SECS`], the owner's decision of
//! 2026-12-05): kept with their contacts but hidden, never synced; back at
//! once with the same id when listed again, then fetched afresh (the fake,
//! as `SOGo`, numbers a new book's `ETag`s and tokens from the start again);
//! never marked by a failed or partial discovery; past the collection limit
//! they are kept the same way.

use super::*;
use crate::contacts::{ContactQuery, ContactsOutcome};
use crate::dav::fake::{Canned, CONTACTS_HOME};
use crate::dav::MAX_COLLECTIONS;

const CAROL: &[u8] =
    b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Carol Secret\r\nEMAIL:carol@example.net\r\nEND:VCARD\r\n";
const CAROL_CHANGED: &[u8] =
    b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Carol Changed\r\nEMAIL:carol@example.net\r\nEND:VCARD\r\n";

/// The names of the contacts listed (all shown books), sorted.
async fn names(env: &Env) -> Vec<String> {
    let mut out: Vec<String> = env
        .handle
        .contacts(ContactQuery {
            limit: 100,
            ..ContactQuery::default()
        })
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|c| c.name)
        .collect();
    out.sort();
    out
}

/// When book `id` went, if it is gone (`Err`: no such row).
async fn gone_at(env: &Env, id: DavCollectionId) -> crate::error::Result<Option<i64>> {
    env.scope.db_for_tests().call(move |s| s.gone_at(id)).await
}

/// The address books listed for the account: (id, name).
async fn listed_books(env: &Env) -> Vec<(DavCollectionId, String)> {
    env.handle.address_books().await.unwrap()[0]
        .books
        .iter()
        .map(|b| (b.id, b.name.clone()))
        .collect()
}

/// The stored address book at `path`.
async fn book_at(env: &Env, path: &str) -> DavCollectionId {
    env.handle
        .dav_collections(env.account.id, DavKind::Contacts)
        .await
        .unwrap()
        .into_iter()
        .find(|c| c.href == path)
        .unwrap()
        .id
}

#[tokio::test]
async fn a_book_gone_from_the_server_is_hidden_then_back_and_fetched_afresh() {
    let env = env(DavState::default()).await;
    let personal = env
        .dav
        .add_collection(DavKind::Contacts, "personal", "Personal");
    let team = env.dav.add_collection(DavKind::Contacts, "team", "Team");
    env.dav.put_item(&personal, "mira.vcf", MIRA_CARD);
    env.dav.put_item(&team, "carol.vcf", CAROL);
    assert!(matches!(
        sync_contacts_now(&env).await,
        ContactsOutcome::Synced { books: 2, .. }
    ));
    let team_id = book_at(&env, &team).await;
    assert_eq!(names(&env).await, ["Carol Secret", "Mira Okafor"]);

    // Team is deleted on the server: the next sync keeps it, hidden.
    env.dav.with(|s| s.collections.retain(|c| c.path != team));
    assert!(matches!(
        sync_contacts_now(&env).await,
        ContactsOutcome::Synced { books: 1, .. }
    ));
    assert!(gone_at(&env, team_id).await.unwrap().is_some());
    assert_eq!(names(&env).await, ["Mira Okafor"]);
    assert_eq!(listed_books(&env).await.len(), 1);
    for err in [
        env.handle.check_address_book(team_id).await.unwrap_err(),
        env.handle
            .dav_items(team_id, Paging::default())
            .await
            .unwrap_err(),
        env.handle
            .set_dav_collection_shown(team_id, false)
            .await
            .unwrap_err(),
    ] {
        assert_eq!(err.code, ErrorCode::NotFound);
    }
    // Never synced: nothing is asked of the server for it.
    env.dav.clear_log();
    let err = env.handle.sync_dav_collection(team_id).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    assert!(env.dav.log().is_empty());
    let book = ContactQuery {
        book: Some(team_id),
        limit: 10,
        ..ContactQuery::default()
    };
    assert_eq!(
        env.handle.contacts(book.clone()).await.unwrap_err().code,
        ErrorCode::NotFound
    );

    // Made again at the same path, with a changed card under the same name
    // and the same version numbers (so the same `ETag` and token as before).
    let again = env.dav.add_collection(DavKind::Contacts, "team", "Team");
    assert_eq!(again, team);
    env.dav.put_item(&team, "carol.vcf", CAROL_CHANGED);
    // Discovery alone brings it back at once, with its id and contacts.
    let DavDiscovery::Found { collections, .. } = env.discover(DavKind::Contacts).await else {
        panic!("none found");
    };
    assert!(collections.iter().any(|c| c.id == team_id));
    assert_eq!(gone_at(&env, team_id).await.unwrap(), None);
    assert_eq!(names(&env).await, ["Carol Secret", "Mira Okafor"]);
    assert_eq!(env.handle.contacts(book).await.unwrap().total, 1);
    // Its next sync fetches every card again: the changed one arrives.
    let report = env.sync(team_id).await;
    assert!(report.complete);
    assert_eq!(names(&env).await, ["Carol Changed", "Mira Okafor"]);
    assert_eq!(listed_books(&env).await.len(), 2);
}

#[tokio::test]
async fn a_failed_or_partial_discovery_never_marks_books_gone() {
    let env = env(DavState::default()).await;
    let personal = env
        .dav
        .add_collection(DavKind::Contacts, "personal", "Personal");
    let team = env.dav.add_collection(DavKind::Contacts, "team", "Team");
    env.dav.put_item(&personal, "mira.vcf", MIRA_CARD);
    env.dav.put_item(&team, "carol.vcf", CAROL);
    sync_contacts_now(&env).await;
    let ids = [book_at(&env, &personal).await, book_at(&env, &team).await];
    let unmarked = || async {
        for id in ids {
            assert_eq!(gone_at(&env, id).await.unwrap(), None);
        }
        assert_eq!(names(&env).await, ["Carol Secret", "Mira Okafor"]);
    };

    // The home's listing fails part way: an error, nothing marked.
    env.dav
        .canned("PROPFIND", CONTACTS_HOME, Canned::status(500));
    assert!(env
        .handle
        .discover_dav(env.account.id, DavKind::Contacts)
        .await
        .is_err());
    assert!(matches!(
        sync_contacts_now(&env).await,
        ContactsOutcome::Failed { .. }
    ));
    unmarked().await;
    env.dav.with(|s| s.canned.clear());

    // The connection is dropped instead of the listing: the service is
    // reported unavailable (or an error), never found, nothing marked.
    env.dav.canned("PROPFIND", CONTACTS_HOME, Canned::hang_up());
    let dropped = env
        .handle
        .discover_dav(env.account.id, DavKind::Contacts)
        .await;
    assert!(
        !matches!(dropped, Ok(DavDiscovery::Found { .. })),
        "{dropped:?}"
    );
    unmarked().await;
    env.dav.with(|s| s.canned.clear());

    // The sign-in is refused.
    env.dav.with(|s| s.password = "something else".into());
    assert_eq!(
        sync_contacts_now(&env).await,
        ContactsOutcome::SignInRefused
    );
    unmarked().await;
    env.dav.with(|s| s.password = PASSWORD.into());

    // No service found at all.
    env.dav.with(|s| {
        s.well_known = WellKnown::NotFound;
        s.sogo = false;
    });
    assert!(matches!(
        sync_contacts_now(&env).await,
        ContactsOutcome::NoneFound { .. }
    ));
    unmarked().await;
}

#[tokio::test]
async fn a_book_past_the_collection_limit_is_kept_gone_and_comes_back() {
    let env = env(DavState::default()).await;
    let paths: Vec<String> = (0..=MAX_COLLECTIONS)
        .map(|n| {
            env.dav
                .add_collection(DavKind::Contacts, &format!("b{n:03}"), &format!("B{n:03}"))
        })
        .collect();
    let last_kept = &paths[MAX_COLLECTIONS - 1];
    env.dav.put_item(last_kept, "carol.vcf", CAROL);
    let DavDiscovery::Found {
        collections,
        skipped,
    } = env.discover(DavKind::Contacts).await
    else {
        panic!("none found");
    };
    assert_eq!((collections.len(), skipped), (MAX_COLLECTIONS, 1));
    let id = book_at(&env, last_kept).await;
    env.sync(id).await;
    assert_eq!(names(&env).await, ["Carol Secret"]);

    // The book past the limit now comes first: Carol's book falls past it.
    env.dav.with(|s| s.collections.rotate_right(1));
    let DavDiscovery::Found { collections, .. } = env.discover(DavKind::Contacts).await else {
        panic!("none found");
    };
    assert_eq!(collections.len(), MAX_COLLECTIONS);
    assert!(collections.iter().all(|c| c.id != id));
    assert!(gone_at(&env, id).await.unwrap().is_some());
    assert_eq!(names(&env).await.len(), 0);

    // Within the limit again: back with its id and Carol.
    env.dav.with(|s| s.collections.rotate_left(1));
    env.discover(DavKind::Contacts).await;
    assert_eq!(gone_at(&env, id).await.unwrap(), None);
    assert_eq!(names(&env).await, ["Carol Secret"]);
}
