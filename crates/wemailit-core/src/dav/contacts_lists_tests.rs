//! Contacts round three against the DAV fake: lists shown, searched,
//! completed and used as recipients. Changing a list is tested in
//! `contacts_lists_write_tests`.

use std::fmt::Write as _;

use super::*;
use crate::contacts::edit::ContactFields;
use crate::contacts::{ContactQuery, ContactShow, ListMember, MAX_RECIPIENT_IDS};
use crate::model::DavItemId;

const MIRA: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:mira-1\r\nFN:Mira Okafor\r\nN:Okafor;Mira;;;\r\nEMAIL:mira@okafor.example\r\nEND:VCARD\r\n";
const BEN: &[u8] =
    b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:urn:uuid:BEN-1\r\nFN:Ben Castillo\r\nEND:VCARD\r\n";
/// In the read-only book only: a list of the personal book never finds it.
const JONAS: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:jonas-1\r\nFN:Jonas Berg\r\nEMAIL:jonas@berg.example\r\nEND:VCARD\r\n";
/// vCard 4: a card, a card without an address, a plain address, a deleted
/// card, a card of another book.
const REVIEW: &[u8] = b"BEGIN:VCARD\r\nVERSION:4.0\r\nUID:review-1\r\nKIND:group\r\nFN:Design Review\r\nMEMBER:urn:uuid:mira-1\r\nMEMBER:urn:uuid:ben-1\r\nMEMBER:mailto:guest@example.net\r\nMEMBER:urn:uuid:gone-1\r\nMEMBER:urn:uuid:jonas-1\r\nEND:VCARD\r\n";
/// Apple's vCard 3 form, one member twice (case differs).
const FAMILY: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:family-1\r\nX-ADDRESSBOOKSERVER-KIND:group\r\nFN:Family\r\nN:Family;;;;\r\nX-ADDRESSBOOKSERVER-MEMBER:urn:uuid:mira-1\r\nX-ADDRESSBOOKSERVER-MEMBER:urn:uuid:MIRA-1\r\nEND:VCARD\r\n";

fn code(e: &crate::error::MailError) -> ErrorCode {
    e.code
}

struct Books {
    personal_path: String,
    personal: DavCollectionId,
    team: DavCollectionId,
}

/// "Personal" (writable) with Mira, Ben and the two lists; "Team"
/// (read-only) with Jonas.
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
    env.dav.put_item(&team_path, "jonas.vcf", JONAS);
    for (name, card) in [
        ("mira.vcf", MIRA),
        ("ben.vcf", BEN),
        ("review.vcf", REVIEW),
        ("family.vcf", FAMILY),
    ] {
        env.dav.put_item(&personal_path, name, card);
    }
    sync_contacts_now(env).await;
    let listed = env.handle.address_books().await.unwrap();
    let id = |name: &str| listed[0].books.iter().find(|b| b.name == name).unwrap().id;
    Books {
        personal: id("Personal"),
        team: id("Team"),
        personal_path,
    }
}

async fn names(env: &Env, show: ContactShow) -> Vec<String> {
    env.handle
        .contacts(ContactQuery {
            show,
            limit: 50,
            ..ContactQuery::default()
        })
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|c| c.name)
        .collect()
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

#[tokio::test]
async fn lists_sit_among_the_contacts_with_the_show_filter() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    assert_eq!(
        names(&env, ContactShow::All).await,
        [
            "Ben Castillo",
            "Design Review",
            "Family",
            "Jonas Berg",
            "Mira Okafor"
        ]
    );
    assert_eq!(
        names(&env, ContactShow::People).await,
        ["Ben Castillo", "Jonas Berg", "Mira Okafor"]
    );
    assert_eq!(
        names(&env, ContactShow::Lists).await,
        ["Design Review", "Family"]
    );
    // Found by search like anyone else, with its member count.
    let page = env
        .handle
        .contacts(ContactQuery {
            text: "review".into(),
            limit: 10,
            ..ContactQuery::default()
        })
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert!(page.items[0].list);
    assert_eq!(page.items[0].members, 5);
    assert_eq!(page.items[0].email, None);
    // Counted with the contacts.
    let listed = env.handle.address_books().await.unwrap();
    let personal = listed[0].books.iter().find(|x| x.id == b.personal).unwrap();
    assert_eq!(personal.contacts, 4);
    assert_eq!(listed[0].sync.contacts, 5);
}

#[tokio::test]
async fn a_list_card_shows_its_members_from_its_own_book_only() {
    let env = env(DavState::default()).await;
    books(&env).await;
    let mira = find(&env, "mira").await;
    let ben = find(&env, "ben").await;
    let review = env
        .handle
        .contact(find(&env, "review").await)
        .await
        .unwrap();
    assert!(review.summary.list);
    // A list of a writable book is changed with Edit List, not the fields.
    assert_eq!(review.editable, Ok(()));
    assert!(review.fields.is_none());
    let list = review.list.unwrap();
    assert_eq!(
        list.members,
        [
            ListMember {
                contact: Some(mira),
                name: "Mira Okafor".into(),
                address: Some("mira@okafor.example".into()),
                key: Some("c:mira-1".into()),
            },
            ListMember {
                contact: Some(ben),
                name: "Ben Castillo".into(),
                address: None,
                key: Some("c:ben-1".into()),
            },
            ListMember {
                contact: None,
                name: String::new(),
                address: Some("guest@example.net".into()),
                key: Some("a:guest@example.net".into()),
            },
        ]
    );
    // The deleted card, and Jonas of another book: never guessed.
    assert_eq!((list.not_found, list.more), (2, 0));

    // Apple's form; a member named twice is one member.
    let family = env
        .handle
        .contact(find(&env, "family").await)
        .await
        .unwrap();
    let list = family.list.unwrap();
    assert_eq!(family.summary.members, 1);
    assert_eq!(list.members.len(), 1);
    assert_eq!(list.members[0].contact, Some(mira));

    // A person has no list.
    assert!(env.handle.contact(mira).await.unwrap().list.is_none());
}

#[tokio::test]
async fn completion_offers_lists_by_name() {
    let env = env(DavState::default()).await;
    books(&env).await;
    let found = env
        .handle
        .complete_addresses("des".into(), 5)
        .await
        .unwrap();
    assert_eq!(found.lists.len(), 1);
    assert_eq!(found.lists[0].name, "Design Review");
    assert_eq!(found.lists[0].members, 5);
    assert_eq!(found.lists[0].book_name, "Personal");
    assert_eq!(found.contacts.len(), 0);
    // People only for the contacts group; no list for a person's name.
    let found = env
        .handle
        .complete_addresses("mira".into(), 5)
        .await
        .unwrap();
    assert_eq!(found.lists.len(), 0);
    assert_eq!(found.contacts.len(), 1);
}

#[tokio::test]
async fn lists_and_people_become_recipients_each_address_once() {
    let env = env(DavState::default()).await;
    books(&env).await;
    let review = find(&env, "review").await;
    let mira = find(&env, "mira").await;
    let ben = find(&env, "ben").await;
    let got = env
        .handle
        .contact_recipients(vec![review, mira, ben, review])
        .await
        .unwrap();
    let addresses: Vec<&str> = got.recipients.iter().map(|r| r.address.as_str()).collect();
    assert_eq!(addresses, ["mira@okafor.example", "guest@example.net"]);
    assert_eq!(got.recipients[0].name, "Mira Okafor");
    assert_eq!(got.recipients[1].name, "");
    // Ben in the list (no address); Ben asked on his own is the same person
    // asked twice, counted each time he is met.
    assert_eq!(got.without_address, 2);
    assert_eq!(got.not_found, 2);
    assert!(!got.truncated);

    // A missing id answers nothing.
    let code_of = |r: Result<crate::contacts::Recipients, crate::error::MailError>| {
        r.map(drop).map_err(|e| code(&e)).unwrap_err()
    };
    assert_eq!(
        code_of(
            env.handle
                .contact_recipients(vec![mira, DavItemId(999_999)])
                .await
        ),
        ErrorCode::NotFound
    );
    assert_eq!(
        code_of(env.handle.contact_recipients(Vec::new()).await),
        ErrorCode::InvalidInput
    );
    assert_eq!(
        code_of(
            env.handle
                .contact_recipients(vec![mira; MAX_RECIPIENT_IDS + 1])
                .await
        ),
        ErrorCode::InvalidInput
    );
}

/// The contact edits never write a list (Edit List and Copy List do).
#[tokio::test]
async fn lists_are_never_changed_or_copied_as_contacts() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let review = find(&env, "review").await;
    env.dav.clear_log();
    let refused = |r: Result<(), ErrorCode>| assert_eq!(r.unwrap_err(), ErrorCode::Refused);
    let base = ContactFields {
        given: "Design".into(),
        ..ContactFields::default()
    };
    let revision = env.handle.contact(review).await.unwrap().revision.unwrap();
    refused(
        env.handle
            .update_contact(review, revision, base.clone(), base)
            .await
            .map(drop)
            .map_err(|e| code(&e)),
    );
    refused(
        env.handle
            .copy_contact(review, b.personal)
            .await
            .map(drop)
            .map_err(|e| code(&e)),
    );
    assert!(env
        .dav
        .log()
        .iter()
        .all(|l| !matches!(l.method.as_str(), "PUT" | "DELETE")));
    // Export keeps the list's card byte for byte.
    let export = env
        .handle
        .export_contacts(crate::contacts::ExportTarget::Contacts(vec![review]))
        .await
        .unwrap();
    assert_eq!(export.vcard.as_bytes(), REVIEW);
    let _ = (b.team, b.personal_path);
}

#[tokio::test]
async fn a_list_past_the_member_cap_says_how_many_more() {
    let env = env(DavState::default()).await;
    let path = env
        .dav
        .add_collection(DavKind::Contacts, "personal", "Personal");
    let mut card = String::from("BEGIN:VCARD\r\nVERSION:4.0\r\nKIND:group\r\nFN:Everyone\r\n");
    for n in 0..=crate::contacts::vcard::MAX_MEMBERS {
        card.push_str("MEMBER:mailto:p");
        card.push_str(&n.to_string());
        card.push_str("@example.org\r\n");
    }
    // Repeated members past the cap are not counted again.
    card.push_str("MEMBER:mailto:p0@example.org\r\nMEMBER:mailto:P1@Example.org\r\n");
    card.push_str("END:VCARD\r\n");
    env.dav.put_item(&path, "everyone.vcf", card.as_bytes());
    // Half its members have no address: the list gives fewer than the
    // address cap, and a person chosen after it still comes.
    let mut half = String::from("BEGIN:VCARD\r\nVERSION:4.0\r\nKIND:group\r\nFN:Half Team\r\n");
    for n in 0..1_200 {
        if n % 2 == 0 {
            let _ = write!(half, "MEMBER:urn:uuid:quiet-{n}\r\n");
            env.dav.put_item(
                &path,
                &format!("quiet-{n}.vcf"),
                format!(
                    "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:quiet-{n}\r\nFN:Quiet {n}\r\nEND:VCARD\r\n"
                )
                .as_bytes(),
            );
        } else {
            let _ = write!(half, "MEMBER:mailto:h{n}@example.org\r\n");
        }
    }
    half.push_str("END:VCARD\r\n");
    env.dav.put_item(&path, "half.vcf", half.as_bytes());
    env.dav.put_item(&path, "mira.vcf", MIRA);
    sync_contacts_now(&env).await;
    let id = find(&env, "everyone").await;
    let contact = env.handle.contact(id).await.unwrap();
    assert_eq!(
        contact.summary.members,
        u32::try_from(crate::contacts::vcard::MAX_MEMBERS).unwrap() + 1
    );
    let list = contact.list.unwrap();
    assert_eq!(list.members.len(), crate::contacts::vcard::MAX_MEMBERS);
    assert_eq!(list.more, 1);
    // A list past its cap fills the address cap: the request stops there.
    let got = env.handle.contact_recipients(vec![id]).await.unwrap();
    assert_eq!(got.recipients.len(), crate::contacts::vcard::MAX_MEMBERS);
    assert_eq!(got.more, 1);
    assert!(!got.truncated, "1,000 addresses, none left out by the cap");

    let half = find(&env, "half").await;
    let mira = find(&env, "mira").await;
    let got = env
        .handle
        .contact_recipients(vec![half, mira])
        .await
        .unwrap();
    // 1,000 members read (500 with an address, 500 without), 200 more not
    // read; Mira, chosen after the list, is still added.
    assert_eq!(got.more, 200);
    assert_eq!(got.without_address, 500);
    assert_eq!(got.recipients.len(), 501);
    assert_eq!(
        got.recipients.last().unwrap().address,
        "mira@okafor.example"
    );
    assert!(!got.truncated);
}

/// SOGo's own list (as Mailcow's SOGo stores a list made in its web UI):
/// members by file name, with the address and name it saved.
const BOARD: &[u8] = b"BEGIN:VLIST\r\nUID:5E4D-61A8B680-3-4F1E3F00.vlf\r\nVERSION:1.0\r\nPRODID:-//Inverse inc.//SOGo 5.5.1//EN\r\nFN:Board\r\nNICKNAME:board\r\nDESCRIPTION:The board\\, all of it\r\nCARD;EMAIL=mira@okafor.example;FN=\"Okafor, Mira\":5E4D-MIRA.vcf\r\nCARD;EMAIL=old-ben@example.org;FN=Ben Castillo:ben.vcf\r\nCARD;EMAIL=gone@example.org;FN=Gone Person:5E4D-GONE.vcf\r\nCARD;EMAIL=broken@example.org;FN=Broken Card:broken.vcf\r\nCARD;EMAIL=crew@example.org;FN=Crew:crew.vcf\r\nCARD;FN=No Address:nowhere.vcf\r\nCARD;EMAIL=mira@okafor.example;FN=Mira:5e4d-mira.VCF\r\nCARD;EMAIL=self@example.org;FN=Board:board.vlf\r\nEND:VLIST\r\n";
/// A vCard list in the same book (a SOGo list naming it is not expanded).
const CREW: &[u8] = b"BEGIN:VCARD\r\nVERSION:4.0\r\nUID:crew-1\r\nKIND:group\r\nFN:Crew\r\nMEMBER:urn:uuid:mira-1\r\nMEMBER:urn:uuid:crew-1\r\nMEMBER:urn:uuid:board-uid\r\nEND:VCARD\r\n";

#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn sogo_lists_are_read_and_used_like_other_lists() {
    let env = env(DavState::default()).await;
    let path = env
        .dav
        .add_collection(DavKind::Contacts, "sogo", "Personal");
    for (name, card) in [
        ("5E4D-MIRA.vcf", MIRA),
        ("ben.vcf", BEN),
        // Unreadable (a card inside a card).
        (
            "broken.vcf",
            &b"BEGIN:VCARD\r\nBEGIN:VCARD\r\nFN:X\r\nEND:VCARD\r\nEND:VCARD\r\n"[..],
        ),
        ("crew.vcf", CREW),
        ("board.vlf", BOARD),
    ] {
        env.dav.put_item(&path, name, card);
    }
    sync_contacts_now(&env).await;
    let board = find(&env, "board").await;
    let mira = find(&env, "mira").await;
    let ben = find(&env, "ben").await;
    let crew = find(&env, "crew").await;

    // A list everywhere: rows, Show, completion; never a person.
    assert_eq!(names(&env, ContactShow::Lists).await, ["Board", "Crew"]);
    assert!(!names(&env, ContactShow::People)
        .await
        .contains(&"Board".into()));
    let card = env.handle.contact(board).await.unwrap();
    assert!(card.summary.list);
    // Seven members: the same file name twice (case aside) is one.
    assert_eq!(card.summary.members, 7);
    assert_eq!(card.editable, Ok(()));
    let read = card.card.as_ref().expect("a SOGo list is read");
    assert_eq!(read.formatted_name, "Board");
    assert_eq!(read.note, "The board, all of it");
    let list = card.list.unwrap();
    assert_eq!(
        list.members,
        [
            ListMember {
                contact: Some(mira),
                name: "Mira Okafor".into(),
                address: Some("mira@okafor.example".into()),
                key: Some("f:5e4d-mira.vcf".into()),
            },
            // The card is there: its (missing) address, not the saved one.
            ListMember {
                contact: Some(ben),
                name: "Ben Castillo".into(),
                address: None,
                key: Some("f:ben.vcf".into()),
            },
            // Gone, and unreadable: what the list saved, as plain addresses.
            ListMember {
                contact: None,
                name: "Gone Person".into(),
                address: Some("gone@example.org".into()),
                key: Some("f:5e4d-gone.vcf".into()),
            },
            ListMember {
                contact: None,
                name: "Broken Card".into(),
                address: Some("broken@example.org".into()),
                key: Some("f:broken.vcf".into()),
            },
        ]
    );
    // Crew and the list itself are lists: not expanded, not "deleted".
    assert_eq!((list.not_found, list.nested, list.more), (1, 2, 0));
    let completion = env
        .handle
        .complete_addresses("boa".into(), 5)
        .await
        .unwrap();
    assert_eq!(completion.lists.len(), 1);
    assert_eq!(completion.lists[0].contact, board);
    assert_eq!(
        completion.contacts,
        [] as [crate::contacts::CompletionContact; 0]
    );

    let got = env.handle.contact_recipients(vec![board]).await.unwrap();
    let addresses: Vec<&str> = got.recipients.iter().map(|r| r.address.as_str()).collect();
    assert_eq!(
        addresses,
        [
            "mira@okafor.example",
            "gone@example.org",
            "broken@example.org"
        ]
    );
    assert_eq!(got.recipients[1].name, "Gone Person");
    assert_eq!(
        (
            got.without_address,
            got.not_found,
            got.nested,
            got.truncated
        ),
        (1, 1, 2, false)
    );

    // A vCard list naming itself and a SOGo list (by UID: none has one
    // that matches) and Mira.
    let crew_list = env.handle.contact(crew).await.unwrap().list.unwrap();
    assert_eq!(crew_list.members.len(), 1);
    assert_eq!((crew_list.nested, crew_list.not_found), (1, 1));

    // Never copied as a contact (Copy List does that).
    env.dav.clear_log();
    let book = env.handle.address_books().await.unwrap()[0].books[0].id;
    assert_eq!(
        env.handle
            .copy_contact(board, book)
            .await
            .map(drop)
            .map_err(|e| code(&e))
            .unwrap_err(),
        ErrorCode::Refused
    );
    assert!(env.dav.log().iter().all(|l| l.method != "PUT"));

    // A `.vcf` export holds vCards only: the SOGo list is left out and
    // counted; the vCard list stays.
    let export = env
        .handle
        .export_contacts(crate::contacts::ExportTarget::Contacts(vec![board, crew]))
        .await
        .unwrap();
    assert_eq!((export.count, export.skipped), (1, 1));
    assert_eq!(export.vcard.as_bytes(), CREW);
    let export = env
        .handle
        .export_contacts(crate::contacts::ExportTarget::Book(book))
        .await
        .unwrap();
    assert!(!export.vcard.contains("VLIST"));
    assert_eq!((export.count, export.skipped), (4, 1));
}

/// The reader on SOGo list text written to hurt: nothing panics, caps hold.
#[test]
fn hostile_sogo_lists_are_read_safely() {
    use crate::contacts::vcard::{read_card, CardMember, ReadCard, MAX_MEMBERS};
    let read = |raw: &[u8]| match read_card(raw, false) {
        ReadCard::Card(card) => Ok(card),
        ReadCard::Unreadable(why) => Err(why),
    };
    // Many members, each named over and over, odd values and parameters.
    let mut raw = String::from("BEGIN:VLIST\r\nFN:Big\r\n");
    for n in 0..3_000 {
        let _ = write!(raw, "CARD;EMAIL=m{n}@example.org;FN=M{n}:m{n}.vcf\r\n");
        let _ = write!(raw, "CARD;EMAIL=M{n}@EXAMPLE.ORG:M{n}.VCF\r\n");
    }
    raw.push_str("CARD;EMAIL=\"a@b\";FN=\"x\u{202e}y\":%2e%2e%2F%00\r\n");
    raw.push_str("CARD;EMAIL=<script>@x;FN=\u{200b}:\r\n");
    raw.push_str("CARD;FN=\"unterminated:x.vcf\r\n");
    raw.push_str("CARD:\u{00e9}\u{0301}.vcf\r\n");
    raw.push_str("CARD;EMAIL=a@b.example:with space.vcf\r\n");
    let card = read(raw.as_bytes()).unwrap();
    assert_eq!(card.members.len(), MAX_MEMBERS);
    // 3,000 file names (each twice, case aside), and four more members;
    // the line whose quote never closes is no content line.
    assert_eq!(card.member_count, 3_000 + 4);
    assert!(card.members.iter().all(|m| match m {
        CardMember::Reference { name, .. } => name.chars().all(|c| !c.is_control()),
        _ => true,
    }));

    // No `END:VLIST`, a nested card, bad bytes, folds splitting a character.
    assert!(read(b"BEGIN:VLIST\r\nFN:Open\r\nCARD;EMAIL=a@b.example:a.vcf").is_ok());
    assert_eq!(
        read(b"BEGIN:VLIST\r\nBEGIN:VCARD\r\nEND:VCARD\r\nEND:VLIST\r\n").unwrap_err(),
        crate::contacts::vcard::Unreadable::Nested
    );
    assert_eq!(
        read(b"BEGIN:VLIST\r\nFN:\xff\r\nEND:VLIST\r\n").unwrap_err(),
        crate::contacts::vcard::Unreadable::Encoding
    );
    let folded = read(b"BEGIN:VLIST\r\nFN:Caf\xc3\r\n \xa9\r\nEND:VLIST\r\n").unwrap();
    assert_eq!(folded.formatted_name, "Caf\u{e9}");
    // A reference with neither a usable file name nor address is unusable;
    // a usable address alone still counts.
    let odd = read(
        b"BEGIN:VLIST\r\nCARD;EMAIL=not an address:  \r\nCARD;EMAIL=a@b.example;FN=A:\r\nEND:VLIST\r\n",
    )
    .unwrap();
    assert_eq!(
        odd.members,
        [
            CardMember::Unusable,
            CardMember::Reference {
                file: None,
                address: Some("a@b.example".into()),
                name: "A".into(),
            }
        ]
    );
    // Too many lines: unreadable, like a vCard.
    let mut long = String::from("BEGIN:VLIST\r\n");
    for _ in 0..=crate::contacts::vcard::MAX_LINES {
        long.push_str("X:1\r\n");
    }
    assert_eq!(
        read(long.as_bytes()).unwrap_err(),
        crate::contacts::vcard::Unreadable::TooLong
    );
    // And never through the indexer's guard for no reason.
    let row = crate::contacts::index_row_guarded(raw.as_bytes());
    assert!(row.is_group && row.readable);
    assert_eq!(row.members.len(), MAX_MEMBERS);
}

#[tokio::test]
async fn a_member_named_by_two_cards_is_not_found_and_mailto_finds_the_contact() {
    let env = env(DavState::default()).await;
    let path = env
        .dav
        .add_collection(DavKind::Contacts, "personal", "Personal");
    let twin = |n: &str| {
        format!(
            "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:urn:uuid:TWIN-1\r\nFN:Twin {n}\r\nEMAIL:twin{n}@example.org\r\nEND:VCARD\r\n"
        )
    };
    env.dav.put_item(&path, "twin-a.vcf", twin("A").as_bytes());
    env.dav.put_item(&path, "twin-b.vcf", twin("B").as_bytes());
    env.dav.put_item(&path, "mira.vcf", MIRA);
    env.dav.put_item(
        &path,
        "pair.vcf",
        b"BEGIN:VCARD\r\nVERSION:4.0\r\nUID:pair-1\r\nKIND:group\r\nFN:Pair\r\nMEMBER:urn:uuid:twin-1\r\nMEMBER:mailto:MIRA@okafor.example\r\nMEMBER:mailto:mira@OKAFOR.example\r\nMEMBER:mailto:stranger@example.org\r\nEND:VCARD\r\n",
    );
    sync_contacts_now(&env).await;
    let pair = find(&env, "pair").await;
    let mira = find(&env, "mira").await;
    let card = env.handle.contact(pair).await.unwrap();
    // The two `mailto:` lines are one member (case aside).
    assert_eq!(card.summary.members, 3);
    let list = card.list.unwrap();
    assert_eq!(
        list.members,
        [
            ListMember {
                contact: Some(mira),
                name: "Mira Okafor".into(),
                address: Some("MIRA@okafor.example".into()),
                key: Some("a:mira@okafor.example".into()),
            },
            ListMember {
                contact: None,
                name: String::new(),
                address: Some("stranger@example.org".into()),
                key: Some("a:stranger@example.org".into()),
            },
        ]
    );
    // Neither twin takes the member's place.
    assert_eq!((list.not_found, list.nested), (1, 0));
    let got = env.handle.contact_recipients(vec![pair]).await.unwrap();
    assert_eq!(got.recipients.len(), 2);
    assert_eq!(got.not_found, 1);
}

/// 500 lists of 1,000 members found nowhere: the work is bounded (members
/// looked at, not only addresses given), the request answers quickly and
/// says it stopped.
#[tokio::test]
async fn recipients_of_many_lists_of_unknown_members_stop_at_the_work_bound() {
    let env = env(DavState::default()).await;
    let path = env
        .dav
        .add_collection(DavKind::Contacts, "personal", "Personal");
    let mut members = String::new();
    for n in 0..crate::contacts::vcard::MAX_MEMBERS {
        let _ = write!(members, "MEMBER:x{n}\r\n");
    }
    for l in 0..MAX_RECIPIENT_IDS {
        let card = format!(
            "BEGIN:VCARD\r\nVERSION:4.0\r\nKIND:group\r\nUID:l{l}\r\nFN:Empty {l}\r\n{members}END:VCARD\r\n"
        );
        env.dav
            .put_item(&path, &format!("l{l}.vcf"), card.as_bytes());
    }
    // A sync that runs out of its time (30 s here, `quick`) keeps what it
    // stored and ends as failed; the next one carries on from there. On a
    // slow store that takes more than one sync, so sync until the book is
    // complete. Each sync is waited for as long as the engine lets it run
    // (`sync_wait`): in the whole suite this one takes some 20 s.
    let mut outcome = sync_contacts_now(&env).await;
    for _ in 0..20 {
        if matches!(
            outcome,
            crate::contacts::ContactsOutcome::Synced { complete: true, .. }
        ) {
            break;
        }
        outcome = sync_contacts_now(&env).await;
    }
    assert!(
        matches!(
            outcome,
            crate::contacts::ContactsOutcome::Synced { complete: true, .. }
        ),
        "{outcome:?}"
    );
    let ids: Vec<DavItemId> = env
        .handle
        .contacts(ContactQuery {
            show: ContactShow::Lists,
            limit: 500,
            ..ContactQuery::default()
        })
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(ids.len(), MAX_RECIPIENT_IDS);
    let started = std::time::Instant::now();
    let got = env.handle.contact_recipients(ids).await.unwrap();
    assert_eq!(got.recipients, [] as [crate::contacts::Recipient; 0]);
    assert!(got.truncated, "stopped at the bound");
    assert_eq!(
        got.not_found,
        crate::contacts::MAX_RECIPIENT_MEMBER_ROWS,
        "5,000 members looked at, no more"
    );
    assert!(
        started.elapsed() < crate::contacts::RECIPIENTS_TIMEOUT,
        "{:?}",
        started.elapsed()
    );
}
