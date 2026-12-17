//! Writing lists, card by card (no server): formats, line-by-line changes,
//! limits and checks.

use std::fmt::Write as _;

use super::*;
use crate::contacts::vcard::CardMember;

const NOW: i64 = 1_790_000_000;

/// Apple's vCard 3 group, with fields WeMailIt does not show.
const APPLE: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nPRODID:-//Apple Inc.//EN\r\nN:Book Club;;;;\r\nFN:Book Club\r\nX-ADDRESSBOOKSERVER-KIND:group\r\nX-ADDRESSBOOKSERVER-MEMBER:urn:uuid:ada-1\r\nX-ADDRESSBOOKSERVER-MEMBER:urn:uuid:ben-2\r\nX-SOMETHING;type=odd:keep me\r\nUID:club-1\r\nREV:2020-01-01T00:00:00Z\r\nEND:VCARD\r\n";

/// SOGo's own list.
const SOGO: &[u8] = b"BEGIN:VLIST\r\nUID:team-1\r\nVERSION:1.0\r\nPRODID:-//Inverse inc.//SOGo//EN\r\nFN:Team\r\nCARD;EMAIL=ada@example.org;FN=Ada Lovelace:ada.vcf\r\nCARD;EMAIL=ben@example.org;FN=Ben:ben.vcf\r\nX-SOGO-THING:keep\r\nEND:VLIST\r\n";

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn changed(applied: Applied) -> Vec<u8> {
    match applied {
        Applied::Changed(bytes) => bytes,
        Applied::Unchanged => panic!("unchanged"),
    }
}

fn read(raw: &[u8]) -> Box<crate::contacts::vcard::Card> {
    match read_card(raw, false) {
        ReadCard::Card(card) => card,
        ReadCard::Unreadable(why) => panic!("unreadable: {why:?}"),
    }
}

fn keys(raw: &[u8]) -> Vec<String> {
    read(raw)
        .members
        .iter()
        .filter_map(CardMember::key)
        .collect()
}

fn person(uid: &str, file: &str, email: &str, name: &str) -> MemberLine {
    MemberLine::Card {
        uid: Some(uid.into()),
        file: Some(file.into()),
        email: Some(email.into()),
        name: name.into(),
    }
}

#[test]
fn members_with_odd_uids_and_file_names_read_back_and_can_be_removed() {
    // UIDs (as written in the card, escaped) and file names with the
    // characters vCard escapes.
    let odd = MemberLine::Card {
        uid: Some(r"we\,ird\;uid\\x".into()),
        file: Some("we,ird;name.vcf".into()),
        email: Some("odd@example.org".into()),
        name: "Odd".into(),
    };
    for raw in [APPLE, SOGO] {
        let body = changed(
            apply_change(
                raw,
                &ListChange {
                    add: vec![odd.clone()],
                    ..ListChange::default()
                },
                NOW,
            )
            .unwrap(),
        );
        let style = if is_vlist(raw) {
            Style::Sogo
        } else {
            Style::Apple
        };
        let key = odd.key(style).unwrap();
        assert!(keys(&body).contains(&key), "{key}: {}", text(&body));
        let back = changed(
            apply_change(
                &body,
                &ListChange {
                    remove: vec![key.clone()],
                    ..ListChange::default()
                },
                NOW,
            )
            .unwrap(),
        );
        assert!(!keys(&back).contains(&key), "{}", text(&back));
        assert_eq!(keys(&back), keys(raw));
    }
    // A file name that would not read back as itself names no member.
    assert_eq!(file_name("/book/a%2Fb.vcf"), None);
    assert_eq!(file_name("/book/a%2525b.vcf"), None);
    assert_eq!(
        file_name("/book/we%2Cird.vcf").as_deref(),
        Some("we,ird.vcf")
    );
}

#[test]
fn an_address_in_the_list_already_is_not_written_twice() {
    // A plain address member, then the contact with that address: skipped.
    let list = b"BEGIN:VCARD\r\nVERSION:4.0\r\nUID:l-1\r\nKIND:group\r\nFN:L\r\nMEMBER:mailto:ada@example.org\r\nEND:VCARD\r\n";
    let applied = apply_change(
        list,
        &ListChange {
            add: vec![person("ada-1", "ada.vcf", "Ada@Example.org", "Ada")],
            ..ListChange::default()
        },
        NOW,
    )
    .unwrap();
    assert_eq!(applied, Applied::Unchanged);
    // A SOGo member by file, then the same address typed: skipped.
    let applied = apply_change(
        SOGO,
        &ListChange {
            add: vec![MemberLine::Address {
                address: "ada@example.org".into(),
                name: String::new(),
            }],
            ..ListChange::default()
        },
        NOW,
    )
    .unwrap();
    assert_eq!(applied, Applied::Unchanged);
    // Taken out in the same change: the address can come back as the contact.
    let body = changed(
        apply_change(
            list,
            &ListChange {
                add: vec![person("ada-1", "ada.vcf", "ada@example.org", "Ada")],
                remove: vec!["a:ada@example.org".into()],
                ..ListChange::default()
            },
            NOW,
        )
        .unwrap(),
    );
    assert_eq!(keys(&body), ["c:ada-1"]);
}

#[test]
fn the_format_is_decided_by_the_book() {
    assert_eq!(
        new_list_format("/SOGo/dav/ada@example.org/Contacts/personal/"),
        ListFormat::Sogo
    );
    assert_eq!(
        new_list_format("/dav/addressbooks/users/ada/contacts/"),
        ListFormat::VCard4
    );
    assert_eq!(ListFormat::Sogo.extension(), "vlf");
    assert_eq!(ListFormat::VCard4.extension(), "vcf");
    assert_eq!(content_type(SOGO), VLIST_CONTENT_TYPE);
    assert_eq!(content_type(APPLE), "text/vcard; charset=utf-8");
}

#[test]
fn a_new_vcard_4_list_names_contacts_by_uid_and_addresses_by_mailto() {
    let body = new_list(
        ListFormat::VCard4,
        "11111111-2222-4333-8444-555555555555",
        "Book Club",
        &[
            person("ada-1", "ada.vcf", "ada@example.org", "Ada"),
            MemberLine::Address {
                address: "o'neil+x@example.org".into(),
                name: "Pat".into(),
            },
        ],
        NOW,
    )
    .unwrap();
    let t = text(&body);
    for line in [
        "BEGIN:VCARD\r\n",
        "VERSION:4.0\r\n",
        "KIND:group\r\n",
        "FN:Book Club\r\n",
        "UID:urn:uuid:11111111-2222-4333-8444-555555555555\r\n",
        "MEMBER:urn:uuid:ada-1\r\n",
        "MEMBER:mailto:o%27neil+x@example.org\r\n",
        "REV:",
        "END:VCARD\r\n",
    ] {
        assert!(t.contains(line), "{line:?} missing: {t}");
    }
    let card = read(&body);
    assert_eq!(card.kind, CardKind::Group);
    assert_eq!(card.formatted_name, "Book Club");
    assert_eq!(
        keys(&body),
        ["c:ada-1".to_owned(), "a:o'neil+x@example.org".to_owned()]
    );
}

#[test]
fn a_new_sogo_list_names_files_with_address_and_name() {
    let body = new_list(
        ListFormat::Sogo,
        "team-2",
        "Team; Two",
        &[
            person(
                "ada-1",
                "Ada+1.vcf",
                "ada@example.org",
                "Ada \"The\" Countess",
            ),
            MemberLine::Address {
                address: "pat@example.org".into(),
                name: String::new(),
            },
        ],
        NOW,
    )
    .unwrap();
    let t = text(&body);
    assert!(t.starts_with("BEGIN:VLIST\r\n"), "{t}");
    assert!(t.contains("FN:Team\\; Two\r\n"), "{t}");
    assert!(
        t.contains("CARD;EMAIL=\"ada@example.org\";FN=\"Ada 'The' Countess\":Ada+1.vcf\r\n"),
        "{t}"
    );
    assert!(t.contains("CARD;EMAIL=\"pat@example.org\":\r\n"), "{t}");
    assert!(!t.contains("REV"), "{t}");
    assert_eq!(content_type(&body), VLIST_CONTENT_TYPE);
    let card = read(&body);
    assert_eq!(card.formatted_name, "Team; Two");
    assert_eq!(
        keys(&body),
        ["f:ada+1.vcf".to_owned(), "r:pat@example.org".to_owned()]
    );
}

#[test]
fn a_change_keeps_every_other_line_byte_for_byte() {
    let change = ListChange {
        name: Some("Readers".into()),
        add: vec![person("cy-3", "cy.vcf", "cy@example.org", "Cy")],
        remove: vec!["c:ben-2".into()],
    };
    let after = changed(apply_change(APPLE, &change, NOW).unwrap());
    let t = text(&after);
    for kept in [
        "PRODID:-//Apple Inc.//EN\r\n",
        "X-ADDRESSBOOKSERVER-KIND:group\r\n",
        "X-ADDRESSBOOKSERVER-MEMBER:urn:uuid:ada-1\r\n",
        "X-SOMETHING;type=odd:keep me\r\n",
        "UID:club-1\r\n",
    ] {
        assert!(t.contains(kept), "{kept:?} lost: {t}");
    }
    assert!(!t.contains("ben-2"), "{t}");
    assert!(
        t.contains("X-ADDRESSBOOKSERVER-MEMBER:urn:uuid:cy-3\r\n"),
        "{t}"
    );
    assert!(t.contains("FN:Readers\r\n"), "{t}");
    assert!(t.contains("N:Readers;;;;\r\n"), "{t}");
    assert!(!t.contains("2020-01-01"), "REV is new: {t}");
    // The new member follows the last member line.
    let ada = t.find("ada-1").unwrap();
    let cy = t.find("cy-3").unwrap();
    let odd = t.find("X-SOMETHING").unwrap();
    assert!(ada < cy && cy < odd, "{t}");
    assert_eq!(keys(&after), ["c:ada-1".to_owned(), "c:cy-3".to_owned()]);
}

#[test]
fn a_sogo_list_change_keeps_its_format_and_has_no_rev() {
    let change = ListChange {
        name: None,
        add: vec![MemberLine::Address {
            address: "pat@example.org".into(),
            name: "Pat".into(),
        }],
        remove: vec!["f:ada.vcf".into()],
    };
    let after = changed(apply_change(SOGO, &change, NOW).unwrap());
    let t = text(&after);
    assert!(t.starts_with("BEGIN:VLIST\r\n"));
    assert!(t.contains("X-SOGO-THING:keep\r\n"));
    assert!(t.contains("CARD;EMAIL=ben@example.org;FN=Ben:ben.vcf\r\n"));
    assert!(!t.contains("ada.vcf"));
    assert!(
        t.contains("CARD;EMAIL=\"pat@example.org\";FN=\"Pat\":\r\n"),
        "{t}"
    );
    assert!(!t.contains("REV"));
    assert!(t.ends_with("END:VLIST\r\n"));
}

#[test]
fn a_sogo_line_pointed_to_a_member_already_there_keeps_its_address() {
    // Recheck L-d: Ada merged into Ben, who is in the list already at
    // another address: Ada's address stays, as a plain line.
    let change = ListChange {
        name: None,
        add: vec![person("ben-2", "ben.vcf", "ada@example.org", "Ben")],
        remove: vec!["f:ada.vcf".into()],
    };
    let after = changed(apply_change(SOGO, &change, NOW).unwrap());
    let t = text(&after);
    assert!(!t.contains("ada.vcf"), "{t}");
    assert!(
        t.contains("CARD;EMAIL=ben@example.org;FN=Ben:ben.vcf\r\n"),
        "{t}"
    );
    assert!(
        t.contains("CARD;EMAIL=\"ada@example.org\";FN=\"Ben\":\r\n"),
        "{t}"
    );
    // At the address Ben's line names already: nothing added twice.
    let change = ListChange {
        name: None,
        add: vec![person("ben-2", "ben.vcf", "ben@example.org", "Ben")],
        remove: vec!["f:ada.vcf".into()],
    };
    let t = text(&changed(apply_change(SOGO, &change, NOW).unwrap()));
    assert_eq!(t.matches("ben@example.org").count(), 1, "{t}");
    // Add To List (nothing removed) of one there already changes nothing.
    let change = ListChange {
        name: None,
        add: vec![person("ben-2", "ben.vcf", "ben@home.example", "Ben")],
        remove: Vec::new(),
    };
    assert_eq!(
        apply_change(SOGO, &change, NOW).unwrap(),
        Applied::Unchanged
    );
}

#[test]
fn nothing_to_change_is_unchanged() {
    // Adding a member already there, and removing one that is not.
    let change = ListChange {
        name: Some("Book Club".into()),
        add: vec![person("ADA-1", "x.vcf", "ada@example.org", "Ada")],
        remove: vec!["c:nobody".into()],
    };
    assert_eq!(
        apply_change(APPLE, &change, NOW).unwrap(),
        Applied::Unchanged
    );
    // Removing one and adding it back leaves it where it is.
    let change = ListChange {
        name: None,
        add: vec![person("ben-2", "b.vcf", "ben@example.org", "Ben")],
        remove: vec!["c:ben-2".into()],
    };
    assert_eq!(
        apply_change(APPLE, &change, NOW).unwrap(),
        Applied::Unchanged
    );
}

#[test]
fn limits_keep_lists_within_a_thousand_members() {
    let mut big = String::from("BEGIN:VCARD\r\nVERSION:4.0\r\nKIND:group\r\nFN:Big\r\n");
    for i in 0..1_001 {
        let _ = write!(big, "MEMBER:urn:uuid:m-{i}\r\n");
    }
    big.push_str("END:VCARD\r\n");
    let add = ListChange {
        add: vec![person("new-1", "n.vcf", "n@example.org", "N")],
        ..ListChange::default()
    };
    match apply_change(big.as_bytes(), &add, NOW) {
        Err(ListRefused::Invalid(p)) => assert_eq!(p[0].field, "members"),
        other => panic!("{other:?}"),
    }
    let remove = ListChange {
        remove: vec!["c:m-1".into()],
        ..ListChange::default()
    };
    assert!(matches!(
        apply_change(big.as_bytes(), &remove, NOW),
        Err(ListRefused::Invalid(_))
    ));
    // Renaming is still possible.
    let rename = ListChange {
        name: Some("Bigger".into()),
        ..ListChange::default()
    };
    let after = changed(apply_change(big.as_bytes(), &rename, NOW).unwrap());
    assert_eq!(read(&after).member_count, 1_001);

    // A list of 1,000 takes no more.
    let mut full = String::from("BEGIN:VCARD\r\nVERSION:4.0\r\nKIND:group\r\nFN:Full\r\n");
    for i in 0..1_000 {
        let _ = write!(full, "MEMBER:urn:uuid:m-{i}\r\n");
    }
    full.push_str("END:VCARD\r\n");
    match apply_change(full.as_bytes(), &add, NOW) {
        Err(ListRefused::Invalid(p)) => assert_eq!(p[0].code, "too_many"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn names_and_addresses_are_checked() {
    assert_eq!(check_name("Book Club"), []);
    assert_eq!(check_name("  ")[0].code, "required");
    assert_eq!(check_name("Club\r\nX-EVIL:1")[0].code, "control_characters");
    assert_eq!(check_name(&"x".repeat(256))[0].code, "too_long");
    assert_eq!(check_address_member("add.0", "pat@example.org", "Pat"), []);
    assert_eq!(
        check_address_member("add.0", "not an address", "")[0].field,
        "add.0.address"
    );
    assert_eq!(
        check_address_member("add.1", "pat@example.org", "Pat\nX")[0].field,
        "add.1.name"
    );
}

#[test]
fn only_lists_of_known_versions_are_changed() {
    assert_eq!(list_editable(APPLE), Ok(()));
    assert_eq!(list_editable(SOGO), Ok(()));
    let person = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ada\r\nEND:VCARD\r\n";
    assert_eq!(list_editable(person), Err(NotEditable::Unreadable));
    let old =
        b"BEGIN:VCARD\r\nVERSION:2.1\r\nX-ADDRESSBOOKSERVER-KIND:group\r\nFN:Old\r\nEND:VCARD\r\n";
    assert_eq!(list_editable(old), Err(NotEditable::OldVersion));
}

#[test]
fn a_contact_is_named_by_its_uid_and_its_file() {
    let card = b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:Ada\\,1\r\nFN:Ada\r\nEND:VCARD\r\n";
    // As written (escaped): a member line names it with the same text.
    assert_eq!(card_uid(card).as_deref(), Some("Ada\\,1"));
    let none = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ada\r\nEND:VCARD\r\n";
    assert_eq!(card_uid(none), None);
    assert_eq!(
        file_name("/SOGo/dav/u/Contacts/personal/Ada%2B1.vcf").as_deref(),
        Some("Ada+1.vcf")
    );
    // A file name with a space cannot be a member (SOGo's names have none).
    assert_eq!(file_name("/b/Ada%201.vcf"), None);
    assert_eq!(file_name("/b/%0D%0A.vcf"), None);
    // A contact without a UID cannot be a member of a vCard list.
    let change = ListChange {
        add: vec![MemberLine::Card {
            uid: None,
            file: Some("x.vcf".into()),
            email: None,
            name: "X".into(),
        }],
        ..ListChange::default()
    };
    assert!(matches!(
        apply_change(APPLE, &change, NOW),
        Err(ListRefused::Invalid(_))
    ));
    // In a SOGo list it is named by its file.
    let after = changed(apply_change(SOGO, &change, NOW).unwrap());
    assert!(text(&after).contains("CARD;FN=\"X\":x.vcf\r\n"));
}

#[test]
fn long_lines_are_folded_and_line_ends_kept() {
    let lf = text(APPLE).replace("\r\n", "\n");
    let name = "N".repeat(120);
    let change = ListChange {
        name: Some(name.clone()),
        ..ListChange::default()
    };
    let after = changed(apply_change(lf.as_bytes(), &change, NOW).unwrap());
    let t = text(&after);
    assert!(!t.contains('\r'), "{t:?}");
    assert!(t.lines().all(|l| l.len() <= 75), "{t}");
    assert_eq!(read(&after).formatted_name, name);
}
