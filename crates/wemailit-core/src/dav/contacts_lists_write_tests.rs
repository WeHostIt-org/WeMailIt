//! Contacts round four against the DAV fake: lists made, changed, undone,
//! deleted to Recently Deleted and restored, copied, and the lists a
//! contact is in (`design/mockups/contact-lists-and-merge.html`, decisions
//! 1 to 7).

use super::*;
use crate::contacts::lists::NewMember;
use crate::contacts::{ContactQuery, ContactWrite, DeleteOutcome, ListSave, RestoreOutcome};
use crate::model::DavItemId;

const MIRA: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:mira-1\r\nFN:Mira Okafor\r\nN:Okafor;Mira;;;\r\nEMAIL:mira@okafor.example\r\nEND:VCARD\r\n";
const BEN: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:ben-1\r\nFN:Ben Castillo\r\nEMAIL:ben@castillo.example\r\nEND:VCARD\r\n";
/// Apple's form with lines WeMailIt does not show (kept byte for byte).
const FAMILY: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nPRODID:-//Apple Inc.//EN\r\nUID:family-1\r\nX-ADDRESSBOOKSERVER-KIND:group\r\nFN:Family\r\nN:Family;;;;\r\nX-ODD;x-param=\"a,b\":kept  as is\r\nNOTE:A long note that is folded here\r\n  and goes on\r\nX-ADDRESSBOOKSERVER-MEMBER:urn:uuid:mira-1\r\nREV:2020-01-01T00:00:00Z\r\nEND:VCARD\r\n";
/// A SOGo list in the read-only book.
const BOARD: &[u8] = b"BEGIN:VLIST\r\nUID:board-1.vlf\r\nVERSION:1.0\r\nFN:Board\r\nCARD;EMAIL=jonas@berg.example;FN=Jonas Berg:jonas.vcf\r\nCARD;FN=No Address:nowhere.vcf\r\nEND:VLIST\r\n";

struct Books {
    personal_path: String,
    team_path: String,
    personal: DavCollectionId,
    team: DavCollectionId,
}

/// "Personal" (writable) with Mira, Ben and Family; "Team" (read-only)
/// with Jonas and the Board list.
async fn books(env: &Env) -> Books {
    let personal_path = env
        .dav
        .add_collection(DavKind::Contacts, "personal", "Personal");
    let team_path = env.dav.add_collection(DavKind::Contacts, "team", "Team");
    env.dav.with(|s| {
        s.collections
            .iter_mut()
            .find(|c| c.path == team_path)
            .unwrap()
            .read_only = true;
    });
    env.dav.put_item(&team_path, "jonas.vcf", JONAS_CARD);
    env.dav.put_item(&team_path, "board.vlf", BOARD);
    for (name, card) in [("mira.vcf", MIRA), ("ben.vcf", BEN), ("family.vcf", FAMILY)] {
        env.dav.put_item(&personal_path, name, card);
    }
    sync_contacts_now(env).await;
    let listed = env.handle.address_books().await.unwrap();
    let id = |name: &str| listed[0].books.iter().find(|b| b.name == name).unwrap().id;
    Books {
        personal: id("Personal"),
        team: id("Team"),
        personal_path,
        team_path,
    }
}

async fn find(env: &Env, text: &str) -> DavItemId {
    let page = env
        .handle
        .contacts(ContactQuery {
            text: text.into(),
            limit: 10,
            ..ContactQuery::default()
        })
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1, "{text}: {page:?}");
    page.items[0].id
}

fn on_server(env: &Env, path: &str, name: &str) -> Option<Vec<u8>> {
    env.dav.with(|s| {
        s.collections
            .iter()
            .find(|c| c.path == path)
            .unwrap()
            .items
            .get(name)
            .map(|(_, body)| body.clone())
    })
}

fn writes(env: &Env) -> Vec<crate::dav::fake::Logged> {
    env.dav
        .log()
        .into_iter()
        .filter(|l| matches!(l.method.as_str(), "PUT" | "DELETE"))
        .collect()
}

fn saved(save: ListSave) -> (crate::contacts::ContactCard, Option<i64>) {
    match save.write {
        ContactWrite::Saved {
            contact,
            kept: true,
            ..
        } => (contact, save.undo),
        other => panic!("not saved: {other:?}"),
    }
}

fn address(address: &str, name: &str) -> NewMember {
    NewMember::Address {
        address: address.into(),
        name: name.into(),
    }
}

/// The members of list `id` as (name, address, key).
async fn members(env: &Env, id: DavItemId) -> Vec<(String, Option<String>, Option<String>)> {
    env.handle
        .contact(id)
        .await
        .unwrap()
        .list
        .unwrap()
        .members
        .into_iter()
        .map(|m| (m.name, m.address, m.key))
        .collect()
}

fn text(body: &[u8]) -> String {
    String::from_utf8(body.to_vec()).unwrap()
}

#[tokio::test]
async fn a_new_list_in_a_sogo_book_is_a_vlist_written_only_where_nothing_is() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let mira = find(&env, "mira").await;
    env.dav.clear_log();

    let (list, undo) = saved(
        env.handle
            .create_list(
                b.personal,
                "Design Review".into(),
                vec![
                    NewMember::Contact(mira),
                    address("guest@example.net", "Guest"),
                ],
            )
            .await
            .unwrap(),
    );
    assert_eq!(undo, None, "a new list is undone by deleting it");
    assert!(list.summary.list);
    assert_eq!(list.summary.name, "Design Review");
    assert_eq!(list.summary.members, 2);
    assert_eq!(list.editable, Ok(()));

    let puts = writes(&env);
    assert_eq!(puts.len(), 1, "{puts:?}");
    assert_eq!(puts[0].if_none_match.as_deref(), Some("*"));
    assert_eq!(puts[0].if_match, None);
    assert_eq!(
        puts[0].content_type.as_deref(),
        Some("text/x-vlist; charset=utf-8")
    );
    let name = puts[0]
        .path
        .strip_prefix(&b.personal_path)
        .unwrap()
        .to_owned();
    assert!(
        std::path::Path::new(&name)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("vlf")),
        "{name}"
    );
    let body = text(&on_server(&env, &b.personal_path, &name).unwrap());
    assert!(body.starts_with("BEGIN:VLIST\r\n"), "{body}");
    for line in [
        "FN:Design Review\r\n",
        "CARD;EMAIL=\"mira@okafor.example\";FN=\"Mira Okafor\":mira.vcf\r\n",
        "CARD;EMAIL=\"guest@example.net\";FN=\"Guest\":\r\n",
        "END:VLIST\r\n",
    ] {
        assert!(body.contains(line), "{line:?} missing: {body}");
    }
    assert!(!body.contains("REV:"), "SOGo lists carry no REV: {body}");
    let got = members(&env, list.summary.id).await;
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[0].0, "Mira Okafor");
    assert_eq!(got[1].1.as_deref(), Some("guest@example.net"));
    assert!(got.iter().all(|m| m.2.is_some()), "{got:?}");
}

#[tokio::test]
async fn new_lists_are_checked_before_anything_is_written() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let jonas = find(&env, "jonas").await;
    let family = find(&env, "family").await;
    env.dav.clear_log();

    // No name, a contact of another book, a list as a member, a bad address.
    let save = env
        .handle
        .create_list(
            b.personal,
            "  ".into(),
            vec![
                NewMember::Contact(jonas),
                NewMember::Contact(family),
                address("not an address", ""),
            ],
        )
        .await
        .unwrap();
    let ContactWrite::Invalid(problems) = save.write else {
        panic!("{save:?}");
    };
    let fields: Vec<_> = problems.iter().map(|p| p.field.as_str()).collect();
    assert_eq!(
        fields,
        ["name", "add.0", "add.1", "add.2.address"],
        "{problems:?}"
    );
    assert_eq!(problems[1].code, "other_book");
    assert_eq!(problems[2].code, "list");

    // Too many at once.
    let many = (0..=crate::contacts::lists::MAX_ADD_MEMBERS)
        .map(|i| address(&format!("p{i}@example.org"), ""))
        .collect();
    let save = env
        .handle
        .create_list(b.personal, "Many".into(), many)
        .await
        .unwrap();
    assert!(matches!(save.write, ContactWrite::Invalid(_)), "{save:?}");

    // A read-only book is refused.
    let err = env
        .handle
        .create_list(b.team, "Mine".into(), Vec::new())
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Refused);
    // An id that is not the owner's book: not found.
    let err = env
        .handle
        .create_list(DavCollectionId(9_999), "Mine".into(), Vec::new())
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn a_list_change_keeps_every_line_it_does_not_change_and_can_be_undone() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let family = find(&env, "family").await;
    let ben = find(&env, "ben").await;
    let card = env.handle.contact(family).await.unwrap();
    assert_eq!(card.editable, Ok(()));
    let revision = card.revision.clone().unwrap();
    let mira_key = members(&env, family).await[0].2.clone().unwrap();
    assert_eq!(mira_key, "c:mira-1");
    env.dav.clear_log();

    let (list, undo) = saved(
        env.handle
            .update_list(
                family,
                Some(revision.clone()),
                Some("Close Family".into()),
                vec![NewMember::Contact(ben), address("aunt@example.org", "")],
                vec![mira_key],
            )
            .await
            .unwrap(),
    );
    let undo = undo.expect("a change can be undone");
    assert_eq!(list.summary.name, "Close Family");
    let puts = writes(&env);
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].if_match.as_deref(), Some(revision.as_str()));
    assert_eq!(
        puts[0].content_type.as_deref(),
        Some("text/vcard; charset=utf-8")
    );
    let body = text(&on_server(&env, &b.personal_path, "family.vcf").unwrap());
    for kept in [
        "PRODID:-//Apple Inc.//EN\r\n",
        "X-ODD;x-param=\"a,b\":kept  as is\r\n",
        "NOTE:A long note that is folded here\r\n  and goes on\r\n",
        "X-ADDRESSBOOKSERVER-KIND:group\r\n",
        "FN:Close Family\r\n",
        "N:Close Family;;;;\r\n",
        "X-ADDRESSBOOKSERVER-MEMBER:urn:uuid:ben-1\r\n",
        "X-ADDRESSBOOKSERVER-MEMBER:mailto:aunt@example.org\r\n",
    ] {
        assert!(body.contains(kept), "{kept:?} missing: {body}");
    }
    assert!(!body.contains("mira-1"), "{body}");
    assert!(!body.contains("REV:2020"), "REV is set again: {body}");
    let got = members(&env, family).await;
    assert_eq!(got.len(), 2, "{got:?}");

    // Undo writes the list back as it was, byte for byte, over the new version.
    let made = list.revision.clone().unwrap();
    env.dav.clear_log();
    let (back, again) = saved(env.handle.undo_list_change(undo).await.unwrap());
    assert_eq!(again, None);
    assert_eq!(back.summary.name, "Family");
    let puts = writes(&env);
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].if_match.as_deref(), Some(made.as_str()));
    assert_eq!(
        on_server(&env, &b.personal_path, "family.vcf").unwrap(),
        FAMILY
    );
    // Undone once only.
    let err = env.handle.undo_list_change(undo).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn a_list_changed_elsewhere_is_never_written_over() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let family = find(&env, "family").await;
    let revision = env.handle.contact(family).await.unwrap().revision.unwrap();

    // An old revision: nothing written, the newer list given back.
    let save = env
        .handle
        .update_list(
            family,
            Some("\"old\"".into()),
            Some("Kin".into()),
            Vec::new(),
            Vec::new(),
        )
        .await
        .unwrap();
    assert!(
        matches!(save.write, ContactWrite::Changed { .. }),
        "{save:?}"
    );
    // A new name needs the revision it was made on.
    let save = env
        .handle
        .update_list(family, None, Some("Kin".into()), Vec::new(), Vec::new())
        .await
        .unwrap();
    let ContactWrite::Invalid(problems) = save.write else {
        panic!("{save:?}");
    };
    assert_eq!(problems[0].field, "revision");

    // Changed on the server since the last sync: If-Match fails, nothing lost.
    let (_, undo) = saved(
        env.handle
            .update_list(
                family,
                Some(revision),
                None,
                vec![address("one@example.org", "")],
                Vec::new(),
            )
            .await
            .unwrap(),
    );
    let newer = b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:family-1\r\nX-ADDRESSBOOKSERVER-KIND:group\r\nFN:Family Elsewhere\r\nEND:VCARD\r\n";
    env.dav.put_item(&b.personal_path, "family.vcf", newer);
    let save = env
        .handle
        .update_list(
            family,
            None,
            None,
            vec![address("two@example.org", "")],
            Vec::new(),
        )
        .await
        .unwrap();
    assert!(
        matches!(save.write, ContactWrite::Changed { .. }),
        "{save:?}"
    );
    assert_eq!(
        on_server(&env, &b.personal_path, "family.vcf").unwrap(),
        newer
    );
    // Undo of the first change neither: the list is not as it left it.
    let save = env.handle.undo_list_change(undo.unwrap()).await.unwrap();
    assert!(
        matches!(save.write, ContactWrite::Changed { .. }),
        "{save:?}"
    );
    assert_eq!(
        on_server(&env, &b.personal_path, "family.vcf").unwrap(),
        newer
    );
}

#[tokio::test]
async fn undo_never_writes_over_a_change_made_after_it() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let family = find(&env, "family").await;
    let newer: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:family-1\r\nX-ADDRESSBOOKSERVER-KIND:group\r\nFN:Family Elsewhere\r\nEND:VCARD\r\n";

    // A change lands on the server between the PUT and the Undo (no sync in
    // between, so only the server can tell): Undo writes nothing.
    let (list, undo) = saved(
        env.handle
            .update_list(
                family,
                None,
                None,
                vec![address("one@example.org", "")],
                Vec::new(),
            )
            .await
            .unwrap(),
    );
    let made = list.revision.unwrap();
    env.dav.put_item(&b.personal_path, "family.vcf", newer);
    env.dav.clear_log();
    let save = env.handle.undo_list_change(undo.unwrap()).await.unwrap();
    assert!(
        matches!(save.write, ContactWrite::Changed { .. }),
        "{save:?}"
    );
    let puts = writes(&env);
    assert_eq!(puts.len(), 1, "{puts:?}");
    assert_eq!(puts[0].if_match.as_deref(), Some(made.as_str()));
    assert_eq!(
        on_server(&env, &b.personal_path, "family.vcf").unwrap(),
        newer
    );

    // A change lands between the PUT and the list fetched again: the
    // version fetched is not the one this change made, so no Undo at all.
    env.dav.with(|s| s.after_put = Some(newer.to_vec()));
    let save = env
        .handle
        .update_list(
            family,
            None,
            None,
            vec![address("two@example.org", "")],
            Vec::new(),
        )
        .await
        .unwrap();
    assert!(matches!(save.write, ContactWrite::Saved { .. }), "{save:?}");
    assert_eq!(save.undo, None, "no Undo over someone else's change");

    // A server that names no version for the write: no Undo either.
    env.dav.with(|s| s.put_etag = false);
    let (_, undo) = saved(
        env.handle
            .update_list(
                family,
                None,
                None,
                vec![address("three@example.org", "")],
                Vec::new(),
            )
            .await
            .unwrap(),
    );
    assert_eq!(undo, None);
}

#[tokio::test]
async fn a_server_that_refuses_sogo_lists_gets_a_vcard_group() {
    for status in [403, 415, 422] {
        let env = env(DavState::default()).await;
        let b = books(&env).await;
        let mira = find(&env, "mira").await;
        env.dav
            .with(|s| s.refuse_type = Some(("text/x-vlist".into(), status)));
        env.dav.clear_log();
        let (list, _) = saved(
            env.handle
                .create_list(b.personal, "Crew".into(), vec![NewMember::Contact(mira)])
                .await
                .unwrap(),
        );
        let puts = writes(&env);
        assert_eq!(puts.len(), 2, "{status}: {puts:?}");
        assert_eq!(
            puts[0].content_type.as_deref(),
            Some("text/x-vlist; charset=utf-8")
        );
        assert_eq!(
            puts[1].content_type.as_deref(),
            Some("text/vcard; charset=utf-8")
        );
        assert_eq!(puts[1].if_none_match.as_deref(), Some("*"));
        let name = puts[1]
            .path
            .strip_prefix(&b.personal_path)
            .unwrap()
            .to_owned();
        assert!(
            std::path::Path::new(&name)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("vcf")),
            "{name}"
        );
        let body = text(&on_server(&env, &b.personal_path, &name).unwrap());
        assert!(body.contains("KIND:group\r\n"), "{body}");
        assert!(body.contains("MEMBER:urn:uuid:mira-1\r\n"), "{body}");
        // Only one list is on the server, and it reads back as the list.
        let lists = env.dav.with(|s| {
            s.collections
                .iter()
                .find(|c| c.path == b.personal_path)
                .unwrap()
                .items
                .keys()
                .filter(|k| k.to_ascii_lowercase().ends_with(".vlf"))
                .count()
        });
        assert_eq!(lists, 0);
        assert_eq!(list.summary.name, "Crew");
        assert_eq!(members(&env, list.summary.id).await.len(), 1);
    }
    // A server that takes them (the usual path) gets one PUT of the .vlf.
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    env.dav.clear_log();
    saved(
        env.handle
            .create_list(b.personal, "Crew".into(), Vec::new())
            .await
            .unwrap(),
    );
    let puts = writes(&env);
    assert_eq!(puts.len(), 1, "{puts:?}");
    assert_eq!(
        puts[0].content_type.as_deref(),
        Some("text/x-vlist; charset=utf-8")
    );
}

#[tokio::test]
async fn a_sogo_address_member_is_found_as_the_person_and_never_written_twice() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let ben = find(&env, "ben").await;
    // Ben's address typed with a name: a SOGo line with an address, a name
    // and no file.
    let (crew, _) = saved(
        env.handle
            .create_list(
                b.personal,
                "Crew".into(),
                vec![address("ben@castillo.example", "Benny")],
            )
            .await
            .unwrap(),
    );
    let lists = env.handle.contact_lists(ben).await.unwrap();
    let entry = lists.iter().find(|m| m.list.id == crew.summary.id).unwrap();
    assert_eq!(entry.key.as_deref(), Some("r:ben@castillo.example"));
    // Adding Ben the contact writes no second line for the same address.
    env.dav.clear_log();
    let save = env
        .handle
        .update_list(
            crew.summary.id,
            None,
            None,
            vec![NewMember::Contact(ben)],
            Vec::new(),
        )
        .await
        .unwrap();
    assert!(matches!(save.write, ContactWrite::Saved { .. }), "{save:?}");
    assert!(writes(&env).is_empty(), "nothing to write");
    assert_eq!(members(&env, crew.summary.id).await.len(), 1);
    // The key from the card's Lists section removes the member.
    saved(
        env.handle
            .update_list(
                crew.summary.id,
                None,
                None,
                Vec::new(),
                vec![entry.key.clone().unwrap()],
            )
            .await
            .unwrap(),
    );
    assert_eq!(members(&env, crew.summary.id).await, []);
}

#[tokio::test]
async fn only_lists_of_writable_books_are_changed() {
    let env = env(DavState::default()).await;
    let _b = books(&env).await;
    let board = find(&env, "board").await;
    let mira = find(&env, "mira").await;
    let card = env.handle.contact(board).await.unwrap();
    assert_eq!(
        card.editable,
        Err(crate::contacts::edit::NotEditable::ReadOnlyBook)
    );
    let err = env
        .handle
        .update_list(
            board,
            None,
            None,
            vec![address("x@example.org", "")],
            Vec::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Refused);
    // A contact is not a list.
    let err = env
        .handle
        .update_list(mira, None, None, Vec::new(), vec!["c:mira-1".into()])
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn a_deleted_list_goes_to_recently_deleted_and_comes_back() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let family = find(&env, "family").await;
    let results = env.handle.delete_contacts(vec![family]).await.unwrap();
    assert!(results[0].list);
    let DeleteOutcome::Deleted { copy } = results[0].outcome else {
        panic!("{results:?}");
    };
    assert_eq!(on_server(&env, &b.personal_path, "family.vcf"), None);
    // Its members are untouched.
    assert!(on_server(&env, &b.personal_path, "mira.vcf").is_some());
    let copies = env.handle.deleted_contacts().await.unwrap();
    assert_eq!(copies.len(), 1);
    assert!(copies[0].list);
    assert_eq!(copies[0].name, "Family");

    env.dav.clear_log();
    let restored = env.handle.restore_contacts(vec![copy]).await.unwrap();
    assert!(
        matches!(restored[0].outcome, RestoreOutcome::Restored { .. }),
        "{restored:?}"
    );
    assert_eq!(
        on_server(&env, &b.personal_path, "family.vcf").unwrap(),
        FAMILY
    );
    assert_eq!(
        writes(&env)[0].content_type.as_deref(),
        Some("text/vcard; charset=utf-8")
    );

    // A SOGo list comes back as one.
    let (list, _) = saved(
        env.handle
            .create_list(b.personal, "Crew".into(), Vec::new())
            .await
            .unwrap(),
    );
    let results = env
        .handle
        .delete_contacts(vec![list.summary.id])
        .await
        .unwrap();
    let DeleteOutcome::Deleted { copy } = results[0].outcome else {
        panic!("{results:?}");
    };
    env.dav.clear_log();
    env.handle.restore_contacts(vec![copy]).await.unwrap();
    assert_eq!(
        writes(&env)[0].content_type.as_deref(),
        Some("text/x-vlist; charset=utf-8")
    );
}

#[tokio::test]
async fn a_list_of_a_read_only_book_is_copied_as_plain_addresses() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let board = find(&env, "board").await;
    let (copy, _) = saved(env.handle.copy_list(board, b.personal).await.unwrap());
    assert_eq!(copy.summary.book, b.personal);
    assert_eq!(copy.summary.name, "Board");
    let got = members(&env, copy.summary.id).await;
    // Jonas by address; the member without one is left out.
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].1.as_deref(), Some("jonas@berg.example"));
    assert!(on_server(&env, &b.team_path, "board.vlf").is_some());
    // Never into a read-only book.
    let err = env.handle.copy_list(board, b.team).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Refused);
}

#[tokio::test]
async fn the_lists_a_contact_is_in_name_its_member_key() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let mira = find(&env, "mira").await;
    let ben = find(&env, "ben").await;
    let family = find(&env, "family").await;
    let (crew, _) = saved(
        env.handle
            .create_list(b.personal, "Crew".into(), vec![NewMember::Contact(mira)])
            .await
            .unwrap(),
    );
    let lists = env.handle.contact_lists(mira).await.unwrap();
    let mut got: Vec<_> = lists.iter().map(|m| (m.list.id, m.key.clone())).collect();
    got.sort();
    let mut want = vec![
        (family, Some("c:mira-1".to_owned())),
        (crew.summary.id, Some("f:mira.vcf".to_owned())),
    ];
    want.sort();
    assert_eq!(got, want);
    // Every list of the book is named, with no key where not a member.
    let lists = env.handle.contact_lists(ben).await.unwrap();
    assert_eq!(lists.len(), 2);
    assert!(lists.iter().all(|m| m.key.is_none()), "{lists:?}");
    // The key removes the member.
    let (_, _) = saved(
        env.handle
            .update_list(
                crew.summary.id,
                None,
                None,
                Vec::new(),
                vec!["f:mira.vcf".into()],
            )
            .await
            .unwrap(),
    );
    assert_eq!(members(&env, crew.summary.id).await, []);
    let err = env
        .handle
        .contact_lists(DavItemId(99_999))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}
