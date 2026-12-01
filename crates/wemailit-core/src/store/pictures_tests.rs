//! The always-load senders (`image_senders`) on both back ends: added once,
//! read back as shown, kept per owner and per mail host, at most
//! [`MAX_IMAGE_SENDERS`] per account, gone with their account.

use super::pictures::MAX_IMAGE_SENDERS;
use super::test_support::{on_postgres, test_store};
use super::*;
use crate::pictures::TrustedSender;

on_postgres!(
    a_sender_is_added_once_read_back_as_shown_and_removed,
    another_owners_senders_are_never_seen_or_removed,
    a_sender_of_an_earlier_host_is_never_read_and_goes_at_the_next_add,
    past_the_limit_the_oldest_senders_go,
    senders_go_with_their_account,
);

fn alice() -> OwnerId {
    OwnerId::new("alice").unwrap()
}

fn bob() -> OwnerId {
    OwnerId::new("bob").unwrap()
}

fn account(store: &mut Store, owner: &OwnerId, host: &str) -> AccountId {
    store
        .insert_account(
            owner,
            &AccountConfig::mailcow("Ada", "ada@example.org", host),
            u32::MAX,
        )
        .unwrap()
        .unwrap()
}

fn count(store: &Store, id: AccountId) -> i64 {
    store
        .conn
        .query_row(
            "SELECT COUNT(*) FROM image_senders WHERE account_id = ?1",
            [id.0],
            |r| r.get(0),
        )
        .unwrap()
}

#[test]
fn a_sender_is_added_once_read_back_as_shown_and_removed() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner, "mail.example.org");

    let added = store
        .add_image_sender(&owner, id, "News@Harbor.example", 100)
        .unwrap()
        .unwrap();
    assert!(added.added_now);
    assert_eq!(added.address, "News@Harbor.example");
    assert_eq!(added.account_id, id);
    assert_eq!(added.added_at, 100);

    // The same address in another case is the same sender, not added again.
    let again = store
        .add_image_sender(&owner, id, "news@harbor.example", 200)
        .unwrap()
        .unwrap();
    assert!(!again.added_now);
    assert_eq!(again.id, added.id);
    assert_eq!(again.address, "News@Harbor.example");
    assert_eq!(again.added_at, 100);
    assert_eq!(count(&store, id), 1);

    let found = store
        .image_sender(&owner, id, "NEWS@harbor.EXAMPLE")
        .unwrap()
        .unwrap();
    assert_eq!(found.id, added.id);
    assert!(!found.added_now);

    let later = store
        .add_image_sender(&owner, id, "club@harbor.example", 300)
        .unwrap()
        .unwrap();
    let listed = store.image_senders(&owner, &[id]).unwrap();
    assert_eq!(
        listed.iter().map(|s| s.id).collect::<Vec<_>>(),
        vec![later.id, added.id],
        "newest first"
    );
    assert!(listed.iter().all(|s| !s.added_now));

    assert!(store.remove_image_sender(&owner, &[id], added.id).unwrap());
    assert!(!store.remove_image_sender(&owner, &[id], added.id).unwrap());
    assert_eq!(
        store
            .image_sender(&owner, id, "news@harbor.example")
            .unwrap(),
        None
    );
    assert_eq!(store.image_senders(&owner, &[id]).unwrap().len(), 1);
}

#[test]
fn another_owners_senders_are_never_seen_or_removed() {
    let mut store = test_store();
    let id = account(&mut store, &alice(), "mail.example.org");
    let sender = store
        .add_image_sender(&alice(), id, "news@harbor.example", 100)
        .unwrap()
        .unwrap();

    assert_eq!(
        store
            .add_image_sender(&bob(), id, "spam@elsewhere.example", 100)
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .image_sender(&bob(), id, "news@harbor.example")
            .unwrap(),
        None
    );
    assert_eq!(store.image_senders(&bob(), &[id]).unwrap(), Vec::new());
    assert!(!store.remove_image_sender(&bob(), &[id], sender.id).unwrap());
    // The owner's own account list must name the sender's account too.
    let other = account(&mut store, &alice(), "mail.example.org");
    assert!(!store
        .remove_image_sender(&alice(), &[other], sender.id)
        .unwrap());
    assert_eq!(count(&store, id), 1);
}

#[test]
fn a_sender_of_an_earlier_host_is_never_read_and_goes_at_the_next_add() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner, "mail.example.org");
    store
        .add_image_sender(&owner, id, "news@harbor.example", 100)
        .unwrap()
        .unwrap();

    let moved = AccountConfig::mailcow("Ada", "ada@example.org", "mail.other.example");
    assert!(store
        .update_account_servers(&owner, id, &moved, None)
        .unwrap());
    assert_eq!(
        store
            .image_sender(&owner, id, "news@harbor.example")
            .unwrap(),
        None
    );
    assert_eq!(store.image_senders(&owner, &[id]).unwrap(), Vec::new());
    assert_eq!(count(&store, id), 1, "kept until the next add");

    let fresh = store
        .add_image_sender(&owner, id, "club@harbor.example", 200)
        .unwrap()
        .unwrap();
    assert!(fresh.added_now);
    assert_eq!(count(&store, id), 1);
    assert_eq!(
        store.image_senders(&owner, &[id]).unwrap(),
        vec![TrustedSender {
            added_now: false,
            ..fresh
        }]
    );
}

#[test]
fn past_the_limit_the_oldest_senders_go() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner, "mail.example.org");
    let host = crate::dav::host_key("mail.example.org");
    {
        let tx = store.conn.write().unwrap();
        for n in 0..MAX_IMAGE_SENDERS {
            let address = format!("sender{n}@example.org");
            tx.execute(
                "INSERT INTO image_senders (account_id, host, address_key, address, added_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                wemailit_sql::params![
                    id.0,
                    host,
                    crate::contacts::address_key(&address),
                    address,
                    i64::try_from(n).unwrap()
                ],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }

    let newest = store
        .add_image_sender(&owner, id, "news@harbor.example", 10_000)
        .unwrap()
        .unwrap();
    assert!(newest.added_now);
    assert_eq!(count(&store, id), i64::try_from(MAX_IMAGE_SENDERS).unwrap());
    assert_eq!(
        store
            .image_sender(&owner, id, "sender0@example.org")
            .unwrap(),
        None,
        "the oldest went"
    );
    assert!(store
        .image_sender(&owner, id, "sender1@example.org")
        .unwrap()
        .is_some());
    assert_eq!(store.image_senders(&owner, &[id]).unwrap()[0].id, newest.id);
}

#[test]
fn senders_go_with_their_account() {
    let mut store = test_store();
    let owner = alice();
    let id = account(&mut store, &owner, "mail.example.org");
    store
        .add_image_sender(&owner, id, "news@harbor.example", 100)
        .unwrap()
        .unwrap();
    assert!(store.delete_account(&owner, id).unwrap());
    assert_eq!(count(&store, id), 0);
}
