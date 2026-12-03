//! Tests of finding duplicates and building a merged card
//! ([`super::merge`]).

use std::collections::HashSet;

use super::merge::{
    candidate, find_groups, merged_card, pair, phone_key, revised, Built, Candidate, MatchReason,
    MergeChoices, Source,
};
use super::vcard::{read_card, ReadCard};
use crate::model::DavItemId;

const NOW: i64 = 1_790_000_000;

fn card(lines: &[&str]) -> Vec<u8> {
    let mut out = String::from("BEGIN:VCARD\r\nVERSION:3.0\r\n");
    for l in lines {
        out.push_str(l);
        out.push_str("\r\n");
    }
    out.push_str("END:VCARD\r\n");
    out.into_bytes()
}

fn person(id: i64, lines: &[&str]) -> Candidate {
    candidate(DavItemId(id), &format!("/b/{id}.vcf"), &card(lines)).unwrap()
}

fn read(raw: &[u8]) -> super::vcard::Card {
    match read_card(raw, false) {
        ReadCard::Card(c) => *c,
        ReadCard::Unreadable(why) => panic!("unreadable: {why:?}"),
    }
}

fn text(raw: &[u8]) -> String {
    String::from_utf8(raw.to_vec()).unwrap()
}

#[test]
fn phone_numbers_match_without_a_leading_zero_or_a_country_code() {
    assert_eq!(phone_key("+44 20 7946 0181"), phone_key("020 7946 0181"));
    assert_eq!(phone_key("+1 (415) 555-0134"), phone_key("415.555.0134"));
    assert_ne!(phone_key("+1 415 555 0134"), phone_key("+1 415 555 0135"));
    assert_eq!(phone_key("112"), None);
    assert_eq!(phone_key("no number"), None);
    assert_eq!(phone_key("0000 0000"), None);
}

#[test]
fn phone_numbers_are_the_same_only_by_the_full_digits() {
    use super::merge::{phone_match, PhoneMatch};
    // With and without the country code or the trunk 0: the same number.
    assert_eq!(
        phone_match("+44 20 7946 0181", "020 7946 0181"),
        PhoneMatch::Equal
    );
    assert_eq!(
        phone_match("0044 20 7946 0181", "020 7946 0181"),
        PhoneMatch::Equal
    );
    assert_eq!(
        phone_match("+1 (415) 555-0134", "415.555.0134"),
        PhoneMatch::Equal
    );
    assert_eq!(
        phone_match("+1 415 555 0134", "+1 (415) 555-0134"),
        PhoneMatch::Same
    );
    assert_eq!(
        phone_match("020 7946 0181", "20 7946 0181"),
        PhoneMatch::Equal
    );
    // The same last nine digits only: alike, never the same.
    assert_eq!(
        phone_match("+1 212 555 0134", "+1 312 555 0134"),
        PhoneMatch::Alike
    );
    assert_eq!(
        phone_match("138 1234 5678", "158 1234 5678"),
        PhoneMatch::Alike
    );
    assert_eq!(
        phone_match("+1 312 555 0134", "212 555 0134"),
        PhoneMatch::Alike
    );
    // A longer difference than a country code is not one.
    assert_eq!(
        phone_match("+4412 20 7946 0181", "020 7946 0181"),
        PhoneMatch::Alike
    );
    assert_eq!(
        phone_match("+1 415 555 0134", "+1 415 555 0135"),
        PhoneMatch::Different
    );
}

#[test]
fn alike_numbers_are_possible_and_both_kept() {
    let people = vec![
        person(1, &["FN:Ben Castillo", "TEL:+1 212 555 0134"]),
        person(2, &["FN:Benjamin C.", "TEL:+1 312 555 0134"]),
        person(3, &["FN:Wei Chen", "TEL:138 1234 5678"]),
        person(4, &["FN:Li Na", "TEL:158 1234 5678"]),
    ];
    let groups = find_groups(&people, &HashSet::new());
    assert_eq!(groups.len(), 2, "{groups:?}");
    assert!(groups.iter().all(|g| g.reason == MatchReason::PhoneAlike));
    assert!(groups.iter().all(|g| !g.reason.likely()));
    assert_eq!(MatchReason::PhoneAlike.as_str(), "phone");

    let kept = card(&[
        "UID:k",
        "FN:Ben Castillo",
        "N:Castillo;Ben;;;",
        "TEL:+1 212 555 0134",
    ]);
    let other = card(&[
        "UID:o",
        "FN:Benjamin C.",
        "TEL:+1 312 555 0134",
        "TEL:212-555-0134",
    ]);
    let built = merged_card(
        Source {
            id: DavItemId(1),
            raw: &kept,
        },
        &[Source {
            id: DavItemId(2),
            raw: &other,
        }],
        &MergeChoices::default(),
        NOW,
    );
    let Built::Card { body, .. } = built else {
        panic!("not merged: {built:?}");
    };
    let phones: Vec<String> = read(&body).phones.into_iter().map(|p| p.text).collect();
    assert_eq!(
        phones,
        ["+1 212 555 0134", "+1 312 555 0134"],
        "212-555-0134 is the first"
    );
}

#[test]
fn duplicates_are_found_by_email_phone_or_name() {
    let people = vec![
        person(1, &["FN:Ben Castillo", "EMAIL:ben.castillo@example.com"]),
        person(
            2,
            &["FN:Benjamin Castillo", "EMAIL:Ben.Castillo@Example.com"],
        ),
        person(3, &["FN:Mira Okafor", "TEL:+44 20 7946 0181"]),
        person(4, &["FN:M. Okafor", "TEL:020 7946 0181"]),
        person(5, &["FN:Sam Ortiz", "EMAIL:sam@example.com"]),
        person(6, &["FN:Sam  Órtiz", "EMAIL:sortiz@example.org"]),
        person(7, &["FN:Lee Park", "EMAIL:lee@example.com"]),
    ];
    let groups = find_groups(&people, &HashSet::new());
    assert_eq!(groups.len(), 3, "{groups:?}");
    let reasons: Vec<_> = groups.iter().map(|g| g.reason).collect();
    assert_eq!(
        reasons,
        [MatchReason::Email, MatchReason::Phone, MatchReason::Name]
    );
    assert_eq!(groups[0].members, [0, 1]);
    assert_eq!(groups[0].value, "ben.castillo@example.com");
    assert_eq!(groups[1].members, [2, 3]);
    assert_eq!(groups[2].members, [4, 5]);
    assert!(groups[0].reason.likely() && !groups[2].reason.likely());
}

#[test]
fn lists_and_shared_values_group_nobody() {
    let list = candidate(
        DavItemId(9),
        "/b/9.vcf",
        &card(&["FN:Team", "X-ADDRESSBOOKSERVER-KIND:group"]),
    );
    assert!(list.is_none());
    // A switchboard number shared by many people is no duplicate.
    let people: Vec<Candidate> = (0..60)
        .map(|i| person(i, &[&format!("FN:Person {i}"), "TEL:+1 415 555 0100"]))
        .collect();
    assert_eq!(find_groups(&people, &HashSet::new()).len(), 0);
}

#[test]
fn not_the_same_person_hides_a_pair_and_shows_it_apart() {
    let people = vec![person(1, &["FN:Sam Ortiz"]), person(2, &["FN:Sam Ortiz"])];
    let hidden: HashSet<_> = [pair("/b/2.vcf", "/b/1.vcf")].into_iter().collect();
    let groups = find_groups(&people, &hidden);
    assert_eq!(groups.len(), 1);
    assert!(groups[0].hidden);
    // Another match shows its own group; the hidden pair stays apart.
    let people = vec![
        person(1, &["FN:Sam Ortiz", "EMAIL:sam@example.com"]),
        person(2, &["FN:Sam Ortiz"]),
        person(3, &["FN:S. Ortiz", "EMAIL:sam@example.com"]),
    ];
    let groups = find_groups(&people, &hidden);
    let shown: Vec<_> = groups.iter().filter(|g| !g.hidden).collect();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].members, [0, 2]);
    let apart: Vec<_> = groups.iter().filter(|g| g.hidden).collect();
    assert_eq!(apart.len(), 1);
    assert_eq!(apart[0].members, [0, 1]);
}

#[test]
fn merging_joins_lists_and_takes_the_chosen_fields() {
    let kept = card(&[
        "UID:kept",
        "FN:Ben Castillo",
        "N:Castillo;Ben;;;",
        "EMAIL;TYPE=WORK:ben.castillo@example.com",
        "TEL;TYPE=CELL:+1 415 555 0134",
        "BDAY:--0312",
        "NOTE:Met at the supplier fair.",
        "X-SOCIAL:keep-me",
    ]);
    let other = card(&[
        "UID:other",
        "FN:Benjamin Castillo",
        "N:Castillo;Benjamin;;;",
        "ORG:Northwind Traders",
        "TITLE:Buyer",
        "EMAIL:BEN.castillo@example.com",
        "EMAIL:ben@home.example",
        "TEL:415 555 0134",
        "BDAY:1988-03-12",
        "URL:https://example.com/ben",
        "NOTE:Prefers calls before noon.",
        "X-SOCIAL:keep-me",
        "RELATED;TYPE=friend:urn:uuid:abc",
        "item7.X-ABRELATEDNAMES:Ana",
        "item7.X-ABLabel:_$!<Sister>!$_",
    ]);
    let o = DavItemId(2);
    let choices = MergeChoices {
        name: Some(o),
        company: Some(o),
        birthday: Some(o),
        both_notes: true,
        ..MergeChoices::default()
    };
    let Built::Card {
        body,
        unknown_added,
    } = merged_card(
        Source {
            id: DavItemId(1),
            raw: &kept,
        },
        &[Source { id: o, raw: &other }],
        &choices,
        NOW,
    )
    else {
        panic!("not merged");
    };
    let c = read(&body);
    assert_eq!(c.formatted_name, "Benjamin Castillo");
    assert_eq!(c.name.given, "Benjamin");
    assert_eq!(c.company, "Northwind Traders");
    assert_eq!(c.title, "Buyer");
    let emails: Vec<_> = c.emails.iter().map(|e| e.address.as_str()).collect();
    assert_eq!(emails, ["ben.castillo@example.com", "ben@home.example"]);
    assert_eq!(c.phones.len(), 1, "the same number once");
    assert_eq!(c.birthday.unwrap().year, Some(1988));
    assert_eq!(c.websites, ["https://example.com/ben"]);
    assert_eq!(
        c.note,
        "Met at the supplier fair.\n\nPrefers calls before noon."
    );
    let t = text(&body);
    assert!(t.contains("UID:kept\r\n"), "the kept card's own UID");
    assert_eq!(t.matches("X-SOCIAL:keep-me").count(), 1, "{t}");
    assert!(t.contains("RELATED;TYPE=friend:urn:uuid:abc\r\n"));
    assert!(t.contains("item8.X-ABRELATEDNAMES:Ana\r\n"), "{t}");
    assert!(t.contains("item8.X-ABLabel:_$!<Sister>!$_\r\n"));
    assert_eq!(unknown_added, 3);
}

#[test]
fn the_chosen_name_moves_whole_with_its_hints_and_stored_values() {
    // Review L4, L6, L5 (name hints) and L7.
    let kept = card(&[
        "UID:k",
        "FN:Ben Castillo",
        "N:Castillo;Ben;;;",
        "X-PHONETIC-FIRST-NAME:ben",
        "ADR;TYPE=HOME:;;1 Main St;Springfield;;12345;USA",
    ]);
    let other = card(&[
        "UID:o",
        "FN:Dr. Benjamin Castillo Jr.",
        "FN;LANGUAGE=es:Dr. Benjamín Castillo Jr.",
        "N:Castillo;Benjamin;;Dr.;Jr.",
        "X-PHONETIC-FIRST-NAME:benjamin",
        "X-ABShowAs:PERSON",
        "NOTE:Line one\\n\\n\\n\\nLine two",
        "ADR;TYPE=HOME:;;1 MAIN ST;springfield;;12345;usa",
    ]);
    let o = DavItemId(2);
    let choices = MergeChoices {
        name: Some(o),
        note: Some(o),
        ..MergeChoices::default()
    };
    let built = merged_card(
        Source {
            id: DavItemId(1),
            raw: &kept,
        },
        &[Source { id: o, raw: &other }],
        &choices,
        NOW,
    );
    let Built::Card { body, .. } = built else {
        panic!("not merged: {built:?}");
    };
    let t = text(&body);
    assert!(t.contains("\r\nN:Castillo;Benjamin;;Dr.;Jr.\r\n"), "{t}");
    assert!(t.contains("\r\nFN:Dr. Benjamin Castillo Jr.\r\n"), "{t}");
    assert!(
        t.contains("FN;LANGUAGE=es:Dr. Benjamín Castillo Jr.\r\n"),
        "{t}"
    );
    assert!(!t.contains("FN:Ben Castillo"), "{t}");
    assert!(t.contains("X-PHONETIC-FIRST-NAME:benjamin\r\n"), "{t}");
    assert!(!t.contains("X-PHONETIC-FIRST-NAME:ben\r\n"), "{t}");
    assert!(t.contains("X-ABShowAs:PERSON\r\n"), "{t}");
    // The note as stored, blank lines and all.
    assert!(t.contains("Line one\\n\\n\\n\\nLine two"), "{t}");
    // The same place written in other case is kept once.
    assert_eq!(read(&body).addresses.len(), 1, "{t}");
}

#[test]
fn unknown_lines_keep_cardinality_version_and_the_kept_name_hints() {
    // Review L5: the kept name stays with its hints; GENDER once; LABEL not
    // into a vCard 4 card; parameters in another case or order are one line.
    let kept = format!(
        "BEGIN:VCARD\r\nVERSION:4.0\r\n{}END:VCARD\r\n",
        [
            "UID:k",
            "FN:Ben Castillo",
            "N:Castillo;Ben;;;",
            "GENDER:M",
            "X-PHONETIC-FIRST-NAME:ben",
            "IMPP;TYPE=home,pref:xmpp:ben@example.com",
        ]
        .map(|l| format!("{l}\r\n"))
        .concat()
    )
    .into_bytes();
    let other = card(&[
        "UID:o",
        "FN:Benjamin Castillo",
        "N:Castillo;Benjamin;;;",
        "GENDER:M;male",
        "X-PHONETIC-FIRST-NAME:benjamin",
        "X-EVOLUTION-FILE-AS:Castillo\\, Benjamin",
        "LABEL;TYPE=HOME:1 Main St",
        "IMPP;type=PREF,HOME:xmpp:ben@example.com",
        "X-SOCIAL:new",
    ]);
    let o = DavItemId(2);
    let built = merged_card(
        Source {
            id: DavItemId(1),
            raw: &kept,
        },
        &[Source { id: o, raw: &other }],
        &MergeChoices::default(),
        NOW,
    );
    let Built::Card {
        body,
        unknown_added,
    } = built
    else {
        panic!("not merged: {built:?}");
    };
    let t = text(&body);
    assert!(t.contains("FN:Ben Castillo\r\n"), "{t}");
    assert_eq!(t.matches("GENDER").count(), 1, "{t}");
    assert!(!t.contains("LABEL"), "{t}");
    assert!(!t.contains("benjamin"), "{t}");
    assert!(!t.contains("X-EVOLUTION-FILE-AS"), "{t}");
    assert_eq!(t.matches("IMPP").count(), 1, "{t}");
    assert!(t.contains("X-SOCIAL:new\r\n"), "{t}");
    assert_eq!(unknown_added, 1);
}

#[test]
fn the_kept_fields_stay_unless_chosen_and_the_photo_moves_as_written() {
    let kept = card(&[
        "UID:k",
        "FN:Mira Okafor",
        "N:Okafor;Mira;;;",
        "TITLE:Manager",
    ]);
    let other = card(&[
        "UID:o",
        "FN:M. Okafor",
        "TITLE:Venue Manager",
        "PHOTO;ENCODING=b;TYPE=PNG:iVBORw0KGgo=",
    ]);
    let o = DavItemId(2);
    let Built::Card { body, .. } = merged_card(
        Source {
            id: DavItemId(1),
            raw: &kept,
        },
        &[Source { id: o, raw: &other }],
        &MergeChoices {
            photo: Some(o),
            ..MergeChoices::default()
        },
        NOW,
    ) else {
        panic!("not merged");
    };
    let c = read(&body);
    assert_eq!(c.formatted_name, "Mira Okafor");
    assert_eq!(c.title, "Manager");
    assert!(text(&body).contains("PHOTO;ENCODING=b;TYPE=PNG:iVBORw0KGgo="));
}

#[test]
fn a_chosen_photo_is_written_in_the_kept_cards_version() {
    use super::merge::photo_for;
    let v4 = |lines: &[&str]| {
        let mut out = String::from("BEGIN:VCARD\r\nVERSION:4.0\r\n");
        for l in lines {
            out.push_str(l);
            out.push_str("\r\n");
        }
        out.push_str("END:VCARD\r\n");
        out.into_bytes()
    };
    let merge = |kept: &[u8], other: &[u8]| -> String {
        let o = DavItemId(2);
        let built = merged_card(
            Source {
                id: DavItemId(1),
                raw: kept,
            },
            &[Source { id: o, raw: other }],
            &MergeChoices {
                photo: Some(o),
                ..MergeChoices::default()
            },
            NOW,
        );
        let Built::Card { body, .. } = built else {
            panic!("not merged: {built:?}");
        };
        text(&body)
    };
    // A vCard 3 photo into a vCard 4 card: a data URI.
    let t = merge(
        &v4(&["UID:k", "FN:Mira Okafor", "N:Okafor;Mira;;;"]),
        &card(&["UID:o", "FN:Mira", "PHOTO;ENCODING=b;TYPE=PNG:iVBORw0KGgo="]),
    );
    assert!(
        t.contains("PHOTO:data:image/png;base64,iVBORw0KGgo=\r\n"),
        "{t}"
    );
    assert!(!t.contains("ENCODING"), "{t}");
    // A vCard 4 photo into a vCard 3 card: ENCODING=b.
    let t = merge(
        &card(&["UID:k", "FN:Mira Okafor", "N:Okafor;Mira;;;"]),
        &v4(&["UID:o", "FN:Mira", "PHOTO:data:image/jpeg;base64,/9j/4AAQ"]),
    );
    assert!(t.contains("PHOTO;ENCODING=b;TYPE=JPEG:/9j/4AAQ\r\n"), "{t}");
    // Links.
    assert_eq!(
        photo_for("PHOTO:https://example.com/a.jpg", false).as_deref(),
        Some("PHOTO;VALUE=uri:https://example.com/a.jpg")
    );
    assert_eq!(
        photo_for("PHOTO;VALUE=uri:https://example.com/a.jpg", true).as_deref(),
        Some("PHOTO:https://example.com/a.jpg")
    );
}

#[test]
fn nothing_new_is_unchanged_and_too_much_is_refused() {
    let kept = card(&["UID:k", "FN:Lee Park", "EMAIL:lee@example.com"]);
    let other = card(&["UID:o", "FN:Lee Park", "EMAIL:LEE@example.com"]);
    let built = merged_card(
        Source {
            id: DavItemId(1),
            raw: &kept,
        },
        &[Source {
            id: DavItemId(2),
            raw: &other,
        }],
        &MergeChoices::default(),
        NOW,
    );
    assert_eq!(built, Built::Unchanged);

    // A vCard 2.1 card is not changed.
    let old = b"BEGIN:VCARD\r\nVERSION:2.1\r\nFN:Old\r\nEND:VCARD\r\n".to_vec();
    let built = merged_card(
        Source {
            id: DavItemId(1),
            raw: &old,
        },
        &[Source {
            id: DavItemId(2),
            raw: &other,
        }],
        &MergeChoices::default(),
        NOW,
    );
    assert!(matches!(built, Built::Refused(_)), "{built:?}");

    // More addresses than a card keeps: a field problem.
    let many: Vec<String> = (0..60).map(|i| format!("EMAIL:p{i}@example.com")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let big = card(&many);
    let built = merged_card(
        Source {
            id: DavItemId(1),
            raw: &kept,
        },
        &[Source {
            id: DavItemId(2),
            raw: &big,
        }],
        &MergeChoices::default(),
        NOW,
    );
    assert!(matches!(built, Built::Invalid(_)), "{built:?}");
}

#[test]
fn the_change_date_is_read_from_rev() {
    let raw = card(&["FN:A", "REV:20261003T101500Z"]);
    assert_eq!(
        revised(&raw),
        Some(("2026-10-03".to_owned(), "20261003101500".to_owned()))
    );
    assert_eq!(revised(&card(&["FN:A"])), None);
}
