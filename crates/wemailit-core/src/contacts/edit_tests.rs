//! Tests of writing cards ([`super::edit`]).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::edit::{
    apply, apply_counted, check, check_base, editable, editor_fields, merge, new_card,
    with_new_uid, AddressEntry, Applied, ContactFields, EditorFields, FieldEntry, FieldProblem,
    NotEditable,
};

/// No problems (shown in full when there are some).
const NO_PROBLEMS: Vec<FieldProblem> = Vec::new();
use super::vcard::{read_card, Birthday, Card, Label, LabelKind, ReadCard};

const NOW: i64 = 1_790_000_000;

fn card(raw: &[u8]) -> Card {
    match read_card(raw, false) {
        ReadCard::Card(c) => *c,
        ReadCard::Unreadable(why) => panic!("unreadable: {why:?}"),
    }
}

fn label(kind: LabelKind) -> Label {
    Label { kind, custom: None }
}

fn changed(raw: &[u8], base: &ContactFields, fields: &ContactFields) -> Vec<u8> {
    match apply(raw, base, fields, NOW).unwrap() {
        Applied::Changed(bytes) => bytes,
        Applied::Unchanged => panic!("nothing changed"),
    }
}

fn lines(raw: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(raw)
        .split("\r\n")
        .map(str::to_owned)
        .collect()
}

/// A card SOGo and an iPhone would leave: groups, labels, a photo, unknown
/// fields, odd parameters and a folded line.
const RICH: &str = "BEGIN:VCARD\r\n\
VERSION:3.0\r\n\
PRODID:-//Apple Inc.//iPhone OS 17.0//EN\r\n\
UID:4D2A-77\r\n\
N:Okafor;Mira;Ada;Dr.;PhD\r\n\
FN:Dr. Mira Ada Okafor PhD\r\n\
ORG:Example Ltd;Research\r\n\
EMAIL;type=INTERNET;type=WORK;type=pref:mira@example.org\r\n\
EMAIL;TYPE=HOME:mira.home@example.net\r\n\
item1.TEL;type=pref:+44 20 7946 0000\r\n\
item1.X-ABLabel:Studio\r\n\
TEL;TYPE=CELL,VOICE:+44 7700 900123\r\n\
item2.ADR;type=HOME:;;1 High St;London;;N1 1AA;United Kingdom\r\n\
item2.X-ABADR:gb\r\n\
X-SOCIALPROFILE;type=twitter;x-user=mira:https://example.com/mira\r\n\
PHOTO;ENCODING=b;TYPE=JPEG:/9j/4AAQSkZJRgABAQEASABIAAD/2wBDAAoHBwgHBgoICAgL\r\n \
CQoLDhgQDg0NDh0VFhEYIx8lJCIfIiEmKzcvJik0KSEiMEExNDk7Pj4+JS5ESUM8SDc9Pjv/\r\n\
NOTE:First line\\nSecond\\, with comma\r\n\
X-CUSTOM;X-PARAM=\"a:b\":kept as is\r\n\
REV:2024-01-02T03:04:05Z\r\n\
END:VCARD\r\n";

#[test]
fn a_new_card_is_vcard_3_with_its_required_lines() {
    let fields = ContactFields {
        given: "Mira".into(),
        family: "Okafor".into(),
        emails: vec![FieldEntry {
            label: label(LabelKind::Work),
            value: "mira@example.org".into(),
        }],
        ..ContactFields::default()
    };
    let raw = new_card("1234-abcd", &fields, NOW);
    let text = String::from_utf8(raw.clone()).unwrap();
    assert!(text.starts_with("BEGIN:VCARD\r\nVERSION:3.0\r\nPRODID:-//WeMailIt//WeMailIt//EN\r\n"));
    assert!(text.contains("\r\nUID:1234-abcd\r\n"));
    assert!(text.contains("\r\nFN:Mira Okafor\r\n"));
    assert!(text.contains("\r\nN:Okafor;Mira;;;\r\n"));
    assert!(text.contains("\r\nREV:"));
    assert!(text.ends_with("END:VCARD\r\n"));
    let back = card(&raw);
    assert_eq!(ContactFields::of_card(&back), fields);
}

#[test]
fn a_new_card_of_a_company_only_is_named_after_it() {
    let fields = ContactFields {
        company: "Example; Ltd, Inc".into(),
        ..ContactFields::default()
    };
    let raw = new_card("u", &fields, NOW);
    let back = card(&raw);
    assert_eq!(back.formatted_name, "Example; Ltd, Inc");
    assert_eq!(back.company, "Example; Ltd, Inc");
    assert!(String::from_utf8(raw)
        .unwrap()
        .contains("ORG:Example\\; Ltd\\, Inc"));
}

#[test]
fn changing_one_email_rewrites_only_its_line() {
    let base = ContactFields::of_card(&card(RICH.as_bytes()));
    let mut fields = base.clone();
    let at = fields
        .emails
        .iter()
        .position(|e| e.value == "mira.home@example.net")
        .unwrap();
    fields.emails[at].value = "mira@home.example".into();
    let out = changed(RICH.as_bytes(), &base, &fields);
    let before = lines(RICH.as_bytes());
    let after = lines(&out);
    assert_eq!(before.len(), after.len());
    for (b, a) in before.iter().zip(&after) {
        if b.starts_with("EMAIL;TYPE=HOME") {
            assert_eq!(a, "EMAIL;TYPE=HOME:mira@home.example");
        } else if b.starts_with("REV:") {
            assert!(a.starts_with("REV:") && a != b);
        } else {
            assert_eq!(a, b, "a line not edited changed");
        }
    }
    let back = card(&out);
    assert_eq!(ContactFields::of_card(&back), fields);
    assert_eq!(back.unknown_count, card(RICH.as_bytes()).unknown_count);
}

#[test]
fn unknown_fields_photos_and_groups_stay_byte_for_byte() {
    let base = ContactFields::of_card(&card(RICH.as_bytes()));
    let mut fields = base.clone();
    fields.title = "Head of Research".into();
    fields.note = "New note\nwith two lines".into();
    let out = changed(RICH.as_bytes(), &base, &fields);
    let text = String::from_utf8(out.clone()).unwrap();
    for kept in [
        "X-SOCIALPROFILE;type=twitter;x-user=mira:https://example.com/mira\r\n",
        "PHOTO;ENCODING=b;TYPE=JPEG:/9j/4AAQSkZJRgABAQEASABIAAD/2wBDAAoHBwgHBgoICAgL\r\n \
         CQoLDhgQDg0NDh0VFhEYIx8lJCIfIiEmKzcvJik0KSEiMEExNDk7Pj4+JS5ESUM8SDc9Pjv/\r\n",
        "X-CUSTOM;X-PARAM=\"a:b\":kept as is\r\n",
        "item1.TEL;type=pref:+44 20 7946 0000\r\nitem1.X-ABLabel:Studio\r\n",
        "item2.ADR;type=HOME:;;1 High St;London;;N1 1AA;United Kingdom\r\nitem2.X-ABADR:gb\r\n",
        "N:Okafor;Mira;Ada;Dr.;PhD\r\n",
        "FN:Dr. Mira Ada Okafor PhD\r\n",
    ] {
        assert!(text.contains(kept), "lost: {kept}");
    }
    assert!(text.contains("\r\nNOTE:New note\\nwith two lines\r\n"));
    assert!(text.contains("\r\nTITLE:Head of Research\r\nEND:VCARD"));
    assert_eq!(ContactFields::of_card(&card(&out)), fields);
}

#[test]
fn the_same_fields_change_nothing() {
    let base = ContactFields::of_card(&card(RICH.as_bytes()));
    assert_eq!(
        apply(RICH.as_bytes(), &base, &base.clone(), NOW).unwrap(),
        Applied::Unchanged
    );
}

#[test]
fn a_name_change_keeps_prefix_and_suffix_and_follows_in_the_shown_name() {
    let base = ContactFields::of_card(&card(RICH.as_bytes()));
    let mut fields = base.clone();
    fields.given = "Amira".into();
    let out = changed(RICH.as_bytes(), &base, &fields);
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("\r\nN:Okafor;Amira;Ada;Dr.;PhD\r\n"));
    assert!(text.contains("\r\nFN:Dr. Amira Ada Okafor PhD\r\n"));
}

#[test]
fn a_shown_name_of_its_own_stays_when_only_the_company_changes() {
    let raw = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Mimi\r\nN:Okafor;Mira;;;\r\nORG:Old;Unit\r\nEND:VCARD\r\n";
    let base = ContactFields::of_card(&card(raw));
    let mut fields = base.clone();
    fields.company = "New".into();
    let text = String::from_utf8(changed(raw, &base, &fields)).unwrap();
    assert!(text.contains("\r\nFN:Mimi\r\n"));
    assert!(text.contains("\r\nORG:New;Unit\r\n"));
}

#[test]
fn a_new_label_drops_the_group_label_it_replaces() {
    let base = ContactFields::of_card(&card(RICH.as_bytes()));
    assert!(base
        .phones
        .iter()
        .any(|p| p.label.kind == LabelKind::Custom));
    let mut fields = base.clone();
    let at = fields
        .phones
        .iter()
        .position(|p| p.label.kind == LabelKind::Custom)
        .unwrap();
    fields.phones[at].label = label(LabelKind::Work);
    let out = changed(RICH.as_bytes(), &base, &fields);
    let text = String::from_utf8(out.clone()).unwrap();
    assert!(text.contains("\r\nTEL;TYPE=pref;TYPE=WORK:+44 20 7946 0000\r\n"));
    assert!(!text.contains("X-ABLabel:Studio"));
    // The address's group and its X-ABADR are someone else's: kept.
    assert!(text.contains("item2.X-ABADR:gb"));
    assert_eq!(ContactFields::of_card(&card(&out)), fields);
}

#[test]
fn removing_and_adding_entries() {
    let base = ContactFields::of_card(&card(RICH.as_bytes()));
    let mut fields = base.clone();
    fields.phones.retain(|p| p.value != "+44 7700 900123");
    fields.addresses.push(AddressEntry {
        label: label(LabelKind::Work),
        street: "2 Low Rd\nFlat 3".into(),
        locality: "Leeds".into(),
        region: String::new(),
        code: "LS1".into(),
        country: "UK".into(),
    });
    fields.emails.push(FieldEntry {
        label: label(LabelKind::Other),
        value: "third@example.com".into(),
    });
    let out = changed(RICH.as_bytes(), &base, &fields);
    let text = String::from_utf8(out.clone()).unwrap();
    assert!(!text.contains("900123"));
    assert!(text.contains("\r\nADR;TYPE=WORK:;;2 Low Rd\\nFlat 3;Leeds;;LS1;UK\r\n"));
    assert!(text.contains("\r\nEMAIL:third@example.com\r\n"));
    let back = ContactFields::of_card(&card(&out));
    assert_eq!(back.addresses.len(), 2);
    assert_eq!(back.emails.len(), 3);
    assert_eq!(back.phones.len(), 1);
}

#[test]
fn values_are_escaped_and_cannot_start_a_line() {
    let raw = new_card(
        "u",
        &ContactFields {
            given: "A".into(),
            ..ContactFields::default()
        },
        NOW,
    );
    let base = ContactFields::of_card(&card(&raw));
    let mut fields = base.clone();
    // The checks refuse these; written anyway, they stay in their line.
    fields.title = "Boss\r\nX-EVIL:1".into();
    fields.note = "a;b,c\\d\nEND:VCARD".into();
    let out = changed(&raw, &base, &fields);
    let text = String::from_utf8(out.clone()).unwrap();
    assert!(!text.contains("\r\nX-EVIL"));
    assert!(!text.contains("\nX-EVIL"));
    assert!(text.contains("NOTE:a\\;b\\,c\\\\d\\nEND:VCARD\r\n"));
    assert_eq!(lines(&out).iter().filter(|l| *l == "END:VCARD").count(), 1);
    let back = card(&out);
    assert_eq!(back.note, "a;b,c\\d\nEND:VCARD");
}

#[test]
fn line_breaks_and_control_characters_are_refused_by_the_checks() {
    let mut fields = ContactFields {
        given: "Mira\r\nX-EVIL:1".into(),
        ..ContactFields::default()
    };
    let problems = check(None, &fields, 2026);
    assert!(problems
        .iter()
        .any(|p| p.field == "given" && p.code == "control_characters"));
    fields.given = "Mira".into();
    fields.title = "Tab\there".into();
    fields.note = "Two\nlines are fine".into();
    fields.phones = vec![FieldEntry {
        label: label(LabelKind::Mobile),
        value: "+44\u{202E}123".into(),
    }];
    let problems = check(None, &fields, 2026);
    let codes: Vec<(&str, &str)> = problems
        .iter()
        .map(|p| (p.field.as_str(), p.code))
        .collect();
    assert!(codes.contains(&("title", "control_characters")));
    assert!(codes.contains(&("phones.0.value", "control_characters")));
    assert!(!codes.iter().any(|(f, _)| *f == "note"));
}

#[test]
fn long_values_are_folded_at_75_octets_on_character_boundaries() {
    let long_ascii = "x".repeat(400);
    let long_wide = "é漢🙂".repeat(60);
    let raw = new_card(
        "u",
        &ContactFields {
            given: "A".into(),
            ..ContactFields::default()
        },
        NOW,
    );
    let base = ContactFields::of_card(&card(&raw));
    let mut fields = base.clone();
    fields.title = long_ascii.clone();
    fields.note = long_wide.clone();
    let out = changed(&raw, &base, &fields);
    for physical in out.split(|b| *b == b'\n') {
        let physical = physical.strip_suffix(b"\r").unwrap_or(physical);
        assert!(physical.len() <= 75, "{} octets", physical.len());
        // Every physical line is whole characters.
        assert!(std::str::from_utf8(physical).is_ok());
    }
    let back = card(&out);
    assert_eq!(back.title, long_ascii);
    assert_eq!(back.note, long_wide);
}

#[test]
fn limits_are_checked() {
    let mut fields = ContactFields {
        given: "x".repeat(1001),
        ..ContactFields::default()
    };
    fields.emails = (0..51)
        .map(|i| FieldEntry {
            label: label(LabelKind::Other),
            value: format!("a{i}@example.com"),
        })
        .collect();
    fields.note = "n".repeat(10_001);
    let problems = check(None, &fields, 2026);
    let codes: Vec<(&str, &str)> = problems
        .iter()
        .map(|p| (p.field.as_str(), p.code))
        .collect();
    assert!(codes.contains(&("given", "too_long")));
    assert!(codes.contains(&("emails", "too_many")));
    assert!(codes.contains(&("note", "too_long")));
}

#[test]
fn checks_say_what_the_mockup_says() {
    let fields = ContactFields {
        emails: vec![FieldEntry {
            label: label(LabelKind::Work),
            value: "not an address".into(),
        }],
        phones: vec![FieldEntry {
            label: label(LabelKind::Mobile),
            value: "call me".into(),
        }],
        website: "example.com".into(),
        birthday: Some(Birthday {
            year: Some(2023),
            month: 2,
            day: 29,
        }),
        ..ContactFields::default()
    };
    let problems = check(None, &fields, 2026);
    let find = |f: &str| problems.iter().find(|p| p.field == f).unwrap();
    assert_eq!(find("emails.0.value").code, "email");
    assert_eq!(
        find("emails.0.value").message,
        "Not a complete email address. It should look like name@example.com."
    );
    assert_eq!(find("phones.0.value").code, "phone");
    assert_eq!(find("website").code, "website");
    assert_eq!(find("birthday").message, "2023 has no 29 February.");
    // An email address is enough of a name.
    assert!(!problems.iter().any(|p| p.code == "required"));
    let empty = check(None, &ContactFields::default(), 2026);
    assert_eq!(empty[0].code, "required");
    assert_eq!(
        empty[0].message,
        "Give the contact a name, a company or an email address."
    );
    for (b, code) in [
        (
            Birthday {
                year: None,
                month: 4,
                day: 31,
            },
            "days_in_month",
        ),
        (
            Birthday {
                year: Some(1899),
                month: 1,
                day: 1,
            },
            "year",
        ),
        (
            Birthday {
                year: Some(2027),
                month: 1,
                day: 1,
            },
            "year",
        ),
        (
            Birthday {
                year: None,
                month: 13,
                day: 1,
            },
            "day_month",
        ),
    ] {
        let f = ContactFields {
            given: "A".into(),
            birthday: Some(b),
            ..ContactFields::default()
        };
        assert_eq!(check(None, &f, 2026)[0].code, code, "{b:?}");
    }
}

#[test]
fn values_already_on_the_card_pass_as_they_are() {
    let raw = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:A\r\nN:;A;;;\r\nTEL:ext. 12\r\nEND:VCARD\r\n";
    let base = ContactFields::of_card(&card(raw));
    assert_eq!(base.phones[0].value, "ext. 12");
    assert_eq!(
        check(Some(&EditorFields::plain(base.clone())), &base, 2026),
        NO_PROBLEMS
    );
}

#[test]
fn a_custom_label_is_kept_but_never_made_up() {
    let base = ContactFields::of_card(&card(RICH.as_bytes()));
    let stored = EditorFields::plain(base.clone());
    assert_eq!(check(Some(&stored), &base, 2026), NO_PROBLEMS);
    let mut fields = base.clone();
    fields.phones[0].label = Label {
        kind: LabelKind::Custom,
        custom: Some("Made up".into()),
    };
    let problems = check(Some(&stored), &fields, 2026);
    assert_eq!(problems[0].code, "custom_label");
    assert_eq!(problems[0].field, "phones.0.label");
}

#[test]
fn birthdays_are_written_in_the_card_s_version() {
    let v3 = new_card(
        "u",
        &ContactFields {
            given: "A".into(),
            birthday: Some(Birthday {
                year: None,
                month: 3,
                day: 9,
            }),
            ..ContactFields::default()
        },
        NOW,
    );
    let text = String::from_utf8(v3.clone()).unwrap();
    assert!(text.contains("BDAY;X-APPLE-OMIT-YEAR=1604:1604-03-09"));
    assert_eq!(
        card(&v3).birthday,
        Some(Birthday {
            year: None,
            month: 3,
            day: 9
        })
    );
    let v4 = b"BEGIN:VCARD\r\nVERSION:4.0\r\nFN:A\r\nN:;A;;;\r\nBDAY:19800101\r\nEND:VCARD\r\n";
    let base = ContactFields::of_card(&card(v4));
    let mut fields = base.clone();
    fields.birthday = Some(Birthday {
        year: None,
        month: 12,
        day: 24,
    });
    let out = changed(v4, &base, &fields);
    assert!(String::from_utf8(out.clone())
        .unwrap()
        .contains("\r\nBDAY:--1224\r\n"));
    assert_eq!(card(&out).birthday, fields.birthday);
}

#[test]
fn lf_cards_stay_lf_and_a_uri_number_is_written_as_text() {
    let raw = b"BEGIN:VCARD\nVERSION:4.0\nFN:A\nN:;A;;;\nTEL;VALUE=uri;TYPE=cell:tel:+1-555-0100\nEND:VCARD\n";
    let base = ContactFields::of_card(&card(raw));
    let mut fields = base.clone();
    fields.phones[0].value = "+1 555 0199".into();
    let out = changed(raw, &base, &fields);
    let text = String::from_utf8(out.clone()).unwrap();
    assert!(!text.contains('\r'));
    assert!(text.contains("\nTEL;TYPE=cell:+1 555 0199\n"));
    assert_eq!(ContactFields::of_card(&card(&out)), fields);
}

#[test]
fn what_is_not_editable() {
    assert_eq!(
        editable(b"BEGIN:VCARD\r\nVERSION:2.1\r\nFN:A\r\nEND:VCARD\r\n"),
        Err(NotEditable::OldVersion)
    );
    assert_eq!(
        editable(b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN;CHARSET=ISO-8859-1:A\r\nEND:VCARD\r\n"),
        Err(NotEditable::Undecodable)
    );
    assert_eq!(editable(b"not a card"), Err(NotEditable::Unreadable));
    assert_eq!(editable(RICH.as_bytes()), Ok(()));
}

#[test]
fn a_copy_gets_a_new_uid_and_keeps_the_rest() {
    let out = with_new_uid(RICH.as_bytes(), "new-uid", NOW).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("\r\nUID:new-uid\r\n"));
    assert!(!text.contains("4D2A-77"));
    assert!(text.contains("X-SOCIALPROFILE;type=twitter"));
}

#[test]
fn a_nickname_list_keeps_the_others() {
    let raw = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:A\r\nN:;A;;;\r\nNICKNAME:Mimi,Mo\r\nEND:VCARD\r\n";
    let base = ContactFields::of_card(&card(raw));
    let mut fields = base.clone();
    fields.nickname = "Mira".into();
    let text = String::from_utf8(changed(raw, &base, &fields)).unwrap();
    assert!(text.contains("\r\nNICKNAME:Mira,Mo\r\n"));
}

#[test]
fn random_input_never_panics() {
    let base = ContactFields::default();
    let fields = ContactFields {
        given: "X".into(),
        ..ContactFields::default()
    };
    let mut seed = 7u64;
    for _ in 0..300 {
        let mut bytes = b"BEGIN:VCARD\r\nVERSION:3.0\r\n".to_vec();
        for _ in 0..40 {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            let pick = b"ABC:;,.\\\r\n \t\"=EMAILTELNADRFX-item1.\xC3\xA9";
            bytes.push(pick[(seed >> 33) as usize % pick.len()]);
        }
        bytes.extend_from_slice(b"\r\nEND:VCARD\r\n");
        let _ = apply(&bytes, &base, &fields, NOW);
        let _ = editable(&bytes);
        let _ = with_new_uid(&bytes, "u", NOW);
    }
}

// --------------------------------------------------------------- round two fixes

/// The stored card's fields, as the server starts a change from them.
fn stored(raw: &[u8]) -> EditorFields {
    editor_fields(raw).unwrap()
}

fn tel_lines(raw: &[u8]) -> Vec<String> {
    lines(raw)
        .into_iter()
        .filter(|l| l.contains("TEL"))
        .collect()
}

const TWICE: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Mira Okafor\r\nN:Okafor;Mira;;;\r\n\
TEL;TYPE=CELL:+44 7700 900123\r\nTEL;TYPE=CELL:+44 7700 900123\r\nEND:VCARD\r\n";

#[test]
fn removing_one_of_two_equal_numbers_removes_one_line() {
    let base = stored(TWICE).fields;
    assert_eq!(base.phones.len(), 2);
    let mut fields = base.clone();
    fields.phones.pop();
    let out = changed(TWICE, &base, &fields);
    assert_eq!(tel_lines(&out), ["TEL;TYPE=CELL:+44 7700 900123"]);
    assert_eq!(stored(&out).fields, fields);
}

#[test]
fn changing_one_copy_and_removing_the_other_keeps_the_change() {
    let base = stored(TWICE).fields;
    let mut fields = base.clone();
    fields.phones[0].value = "+44 20 7946 0999".into();
    fields.phones.pop();
    let out = changed(TWICE, &base, &fields);
    assert_eq!(tel_lines(&out), ["TEL;TYPE=CELL:+44 20 7946 0999"]);
    assert_eq!(stored(&out).fields, fields);
}

#[test]
fn reordering_rows_writes_nothing() {
    let raw = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:A\r\nN:;A;;;\r\nTEL;TYPE=CELL:+1 555 0100\r\n\
TEL;TYPE=HOME:+1 555 0200\r\nEND:VCARD\r\n";
    let base = stored(raw).fields;
    let mut fields = base.clone();
    fields.phones.reverse();
    assert_eq!(apply(raw, &base, &fields, NOW).unwrap(), Applied::Unchanged);
}

#[test]
fn duplicates_differing_only_in_type_lose_the_right_one() {
    let raw = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:A\r\nN:;A;;;\r\nTEL;TYPE=WORK:+1 555 0100\r\n\
TEL;TYPE=HOME:+1 555 0100\r\nADR;TYPE=HOME:;;1 High St;London;;;\r\n\
ADR;TYPE=HOME:;;1 High St;London;;;\r\nEND:VCARD\r\n";
    let base = stored(raw).fields;
    let mut fields = base.clone();
    fields.phones.retain(|p| p.label.kind != LabelKind::Home);
    fields.addresses.pop();
    let out = changed(raw, &base, &fields);
    assert_eq!(tel_lines(&out), ["TEL;TYPE=WORK:+1 555 0100"]);
    let adr: Vec<String> = lines(&out)
        .into_iter()
        .filter(|l| l.starts_with("ADR"))
        .collect();
    assert_eq!(adr, ["ADR;TYPE=HOME:;;1 High St;London;;;"]);
    assert_eq!(stored(&out).fields, fields);
}

#[test]
fn the_conflict_merge_keeps_both_changes() {
    let old = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Mira Okafor\r\nN:Okafor;Mira;;;\r\n\
TITLE:Engineer\r\nEMAIL;TYPE=WORK:mira@example.org\r\nTEL;TYPE=CELL:+44 7700 900123\r\nEND:VCARD\r\n";
    // On the server meanwhile: a new title and a second number.
    let newer = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Mira Okafor\r\nN:Okafor;Mira;;;\r\n\
TITLE:Lead Engineer\r\nEMAIL;TYPE=WORK:mira@example.org\r\nTEL;TYPE=CELL:+44 7700 900123\r\n\
TEL;TYPE=HOME:+44 20 7946 0001\r\nEND:VCARD\r\n";
    // Mine, from the old version: a new address and a note.
    let old_base = stored(old).fields;
    let mut mine = old_base.clone();
    mine.emails[0].value = "mira@new.example".into();
    mine.note = "Met at the conference".into();
    let newer_base = stored(newer).fields;
    let merged = merge(&old_base, &mine, &newer_base);
    assert_eq!(merged.title, "Lead Engineer");
    assert_eq!(merged.phones.len(), 2);
    assert_eq!(merged.emails[0].value, "mira@new.example");
    assert_eq!(merged.note, "Met at the conference");
    let out = changed(newer, &newer_base, &merged);
    let text = String::from_utf8(out.clone()).unwrap();
    assert!(text.contains("TITLE:Lead Engineer\r\n"));
    assert!(text.contains("TEL;TYPE=HOME:+44 20 7946 0001\r\n"));
    assert!(text.contains("EMAIL;TYPE=WORK:mira@new.example\r\n"));
    assert_eq!(stored(&out).fields, merged);
    // A removal of an entry the server changed meanwhile removes nothing.
    let mut gone = old_base.clone();
    gone.phones.clear();
    let mut newer_changed = newer_base.clone();
    newer_changed.phones[0].value = "+44 7700 900999".into();
    let merged = merge(&old_base, &gone, &newer_changed);
    assert_eq!(merged.phones, newer_changed.phones);
}

#[test]
fn a_long_note_is_locked_and_never_cut() {
    let long = "word ".repeat(2_500); // 12,500 characters
    let raw = format!(
        "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:A\r\nN:;A;;;\r\nNOTE:{}\r\nEND:VCARD\r\n",
        long.trim()
    );
    let s = stored(raw.as_bytes());
    assert_eq!(s.locked, ["note"]);
    assert!(s.fields.note.chars().count() <= 10_000);
    // Changing it is refused; changing something else keeps it byte for byte.
    let mut fields = s.fields.clone();
    fields.note.push_str(" more");
    let problems = check(Some(&s), &fields, 2026);
    assert_eq!(
        (problems[0].field.as_str(), problems[0].code),
        ("note", "not_editable")
    );
    let mut fields = s.fields.clone();
    fields.title = "Boss".into();
    assert_eq!(check(Some(&s), &fields, 2026), NO_PROBLEMS);
    let out = changed(raw.as_bytes(), &s.fields, &fields);
    assert!(String::from_utf8(out)
        .unwrap()
        .contains(&format!("NOTE:{}\r\n", long.trim())));
}

#[test]
fn a_note_is_edited_as_stored_not_as_shown() {
    // Two spaces and an indented line: shown cleaned, edited as stored.
    let raw = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:A\r\nN:;A;;;\r\nNOTE:Items:\\n  one  two\r\nEND:VCARD\r\n";
    let s = stored(raw);
    assert_eq!(s.locked, Vec::<&str>::new());
    assert_eq!(s.fields.note, "Items:\n  one  two");
    let mut fields = s.fields.clone();
    fields.note = "Items:\n  one  two\n  three".into();
    let out = changed(raw, &s.fields, &fields);
    assert!(String::from_utf8(out)
        .unwrap()
        .contains("NOTE:Items:\\n  one  two\\n  three\r\n"));
    // Over the limit when typed: a problem, never cut.
    fields.note = "n".repeat(10_001);
    let problems = check(Some(&s), &fields, 2026);
    assert_eq!(
        (problems[0].field.as_str(), problems[0].code),
        ("note", "too_long")
    );
}

#[test]
fn an_unreadable_birthday_is_replaced_not_doubled() {
    let raw = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:A\r\nN:;A;;;\r\nBDAY;VALUE=text:circa 1980\r\nEND:VCARD\r\n";
    let s = stored(raw);
    assert_eq!(s.fields.birthday, None);
    let mut fields = s.fields.clone();
    fields.birthday = Some(Birthday {
        year: Some(1980),
        month: 5,
        day: 4,
    });
    let out = changed(raw, &s.fields, &fields);
    let bdays: Vec<String> = lines(&out)
        .into_iter()
        .filter(|l| l.starts_with("BDAY"))
        .collect();
    assert_eq!(bdays, ["BDAY:1980-05-04"]);
}

#[test]
fn clearing_a_company_with_units_is_refused_and_keeps_them() {
    let raw = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:A\r\nN:;A;;;\r\nORG:Acme;Sales\r\nEND:VCARD\r\n";
    let s = stored(raw);
    assert!(s.org_units);
    let mut fields = s.fields.clone();
    fields.company = String::new();
    let problems = check(Some(&s), &fields, 2026);
    assert_eq!(
        (problems[0].field.as_str(), problems[0].code),
        ("company", "company_units")
    );
    // Even if asked directly, the units stay.
    let out = apply(raw, &s.fields, &fields, NOW).unwrap();
    assert_eq!(out, Applied::Unchanged);
    // Changing it keeps them.
    fields.company = "Acme Ltd".into();
    let out = changed(raw, &s.fields, &fields);
    assert!(String::from_utf8(out)
        .unwrap()
        .contains("\r\nORG:Acme Ltd;Sales\r\n"));
    // A company alone can be cleared.
    let alone = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:A\r\nN:;A;;;\r\nORG:Acme\r\nEND:VCARD\r\n";
    let s = stored(alone);
    let mut fields = s.fields.clone();
    fields.company = String::new();
    assert_eq!(check(Some(&s), &fields, 2026), NO_PROBLEMS);
    assert!(!String::from_utf8(changed(alone, &s.fields, &fields))
        .unwrap()
        .contains("ORG"));
}

#[test]
fn a_shown_name_of_its_own_stays_when_the_name_changes() {
    let raw = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Okafor, Mira\r\nN:Okafor;Mira;;;\r\nEND:VCARD\r\n";
    let s = stored(raw);
    let mut fields = s.fields.clone();
    fields.family = "Okafor-Lee".into();
    let text = String::from_utf8(changed(raw, &s.fields, &fields)).unwrap();
    assert!(text.contains("\r\nFN:Okafor\\, Mira\r\n") || text.contains("\r\nFN:Okafor, Mira\r\n"));
    assert!(text.contains("\r\nN:Okafor-Lee;Mira;;;\r\n"));
}

#[test]
fn a_label_change_keeps_the_value_as_written() {
    let raw = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:A\r\nN:;A;;;\r\nTEL;TYPE=CELL:555-1234,,9\r\n\
EMAIL;TYPE=HOME:mailto:a@example.org\r\nEND:VCARD\r\n";
    let s = stored(raw);
    let mut fields = s.fields.clone();
    fields.phones[0].label = label(LabelKind::Work);
    fields.emails[0].label = label(LabelKind::Work);
    let text = String::from_utf8(changed(raw, &s.fields, &fields)).unwrap();
    assert!(text.contains("\r\nTEL;TYPE=WORK:555-1234,,9\r\n"), "{text}");
    assert!(
        text.contains("\r\nEMAIL;TYPE=WORK:mailto:a@example.org\r\n"),
        "{text}"
    );

    let uri = b"BEGIN:VCARD\r\nVERSION:4.0\r\nFN:A\r\nN:;A;;;\r\nTEL;VALUE=uri;TYPE=cell:tel:+1-555-0100;ext=12\r\nEND:VCARD\r\n";
    let s = stored(uri);
    let mut fields = s.fields.clone();
    fields.phones[0].label = label(LabelKind::Home);
    let text = String::from_utf8(changed(uri, &s.fields, &fields)).unwrap();
    assert!(
        text.contains("\r\nTEL;VALUE=uri;TYPE=home:tel:+1-555-0100;ext=12\r\n"),
        "{text}"
    );
}

#[test]
fn a_custom_label_moved_to_another_row_is_kept() {
    let s = stored(RICH.as_bytes());
    let mut fields = s.fields.clone();
    let studio = fields
        .phones
        .iter()
        .position(|p| p.label.kind == LabelKind::Custom)
        .unwrap();
    let cell = fields
        .phones
        .iter()
        .position(|p| p.label.kind == LabelKind::Mobile)
        .unwrap();
    let custom = fields.phones[studio].label.clone();
    fields.phones[cell].label = custom.clone();
    fields.phones[studio].label = label(LabelKind::Work);
    assert_eq!(check(Some(&s), &fields, 2026), NO_PROBLEMS);
    let out = changed(RICH.as_bytes(), &s.fields, &fields);
    let back = stored(&out).fields;
    let moved = back
        .phones
        .iter()
        .find(|p| p.value == "+44 7700 900123")
        .unwrap();
    assert_eq!(moved.label, custom);
    // A new row may take it too.
    let mut fields = s.fields.clone();
    fields.phones.push(FieldEntry {
        label: custom.clone(),
        value: "+44 20 7946 0555".into(),
    });
    let back = stored(&changed(RICH.as_bytes(), &s.fields, &fields)).fields;
    assert!(back
        .phones
        .iter()
        .any(|p| p.value == "+44 20 7946 0555" && p.label == custom));
}

#[test]
fn relabelling_keeps_quoted_types_quoted() {
    let raw = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:A\r\nN:;A;;;\r\nTEL;TYPE=\"cell,x:y\":+1 555 0100\r\nEND:VCARD\r\n";
    let s = stored(raw);
    let mut fields = s.fields.clone();
    fields.phones[0].label = label(LabelKind::Home);
    let text = String::from_utf8(changed(raw, &s.fields, &fields)).unwrap();
    assert!(
        text.contains("\r\nTEL;TYPE=\"x:y\";TYPE=HOME:+1 555 0100\r\n"),
        "{text}"
    );
    assert_eq!(stored(text.as_bytes()).fields, fields);
}

#[test]
fn line_and_paragraph_separators_are_refused() {
    for bad in ["a\u{2028}b", "a\u{2029}b"] {
        let fields = ContactFields {
            given: "A".into(),
            title: bad.into(),
            note: bad.into(),
            ..ContactFields::default()
        };
        let problems = check(None, &fields, 2026);
        assert!(problems
            .iter()
            .any(|p| p.field == "title" && p.code == "control_characters"));
        assert!(problems
            .iter()
            .any(|p| p.field == "note" && p.code == "control_characters"));
    }
    // Written anyway, they never stand in a line.
    let raw = new_card(
        "u",
        &ContactFields {
            given: "A".into(),
            note: "x\u{2028}END:VCARD".into(),
            ..ContactFields::default()
        },
        NOW,
    );
    let text = String::from_utf8(raw).unwrap();
    assert!(!text.contains('\u{2028}'));
    assert!(text.contains("NOTE:x\\nEND:VCARD\r\n"));
}

#[test]
fn values_on_the_stored_card_decide_not_the_base() {
    let raw = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:A\r\nN:;A;;;\r\nTEL:ext. 12\r\nEND:VCARD\r\n";
    let s = stored(raw);
    // An odd value already on the card passes; the same odd value as a new
    // number does not, whatever a client says the card had.
    assert_eq!(check(Some(&s), &s.fields, 2026), NO_PROBLEMS);
    let mut fields = s.fields.clone();
    fields.phones.push(FieldEntry {
        label: label(LabelKind::Work),
        value: "call me".into(),
    });
    let problems = check(Some(&s), &fields, 2026);
    assert_eq!(problems[0].field, "phones.1.value");
    // A custom label the stored card does not have is refused.
    fields.phones.pop();
    fields.phones[0].label = Label {
        kind: LabelKind::Custom,
        custom: Some("Studio".into()),
    };
    assert_eq!(check(Some(&s), &fields, 2026)[0].code, "custom_label");
}

#[test]
fn the_base_is_capped_like_the_fields() {
    let mut base = ContactFields {
        given: "x".repeat(1_001),
        ..ContactFields::default()
    };
    base.phones = (0..51)
        .map(|i| FieldEntry {
            label: label(LabelKind::Other),
            value: format!("+1 555 {i:04}"),
        })
        .collect();
    let problems = check_base(&base);
    let codes: Vec<(&str, &str)> = problems
        .iter()
        .map(|p| (p.field.as_str(), p.code))
        .collect();
    assert!(codes.contains(&("base.given", "too_long")));
    assert!(codes.contains(&("base.phones", "too_many")));
    assert_eq!(check_base(&stored(RICH.as_bytes()).fields), NO_PROBLEMS);
}

#[test]
fn line_work_is_counted_and_bounded() {
    // 200 lines of the same number (the most edited): removing 50 reads
    // each line once.
    let mut raw = String::from("BEGIN:VCARD\r\nVERSION:3.0\r\nFN:A\r\nN:;A;;;\r\n");
    for _ in 0..200 {
        raw.push_str("TEL;TYPE=CELL:+1 555 0100\r\n");
    }
    raw.push_str("END:VCARD\r\n");
    let s = stored(raw.as_bytes());
    assert_eq!(s.fields.phones.len(), 50); // the reader shows 50
    let mut fields = s.fields.clone();
    fields.phones.clear();
    let (result, work) = apply_counted(raw.as_bytes(), &s.fields, &fields, NOW);
    let out = match result.unwrap() {
        Applied::Changed(out) => out,
        Applied::Unchanged => panic!("nothing changed"),
    };
    assert_eq!(tel_lines(&out).len(), 150);
    assert!(work < 3_000, "work {work}");
    // One line more of one property, or too many lines in all: not edited.
    let over = raw.replace("END:VCARD", "TEL:+1 555 0101\r\nEND:VCARD");
    assert_eq!(editable(over.as_bytes()), Err(NotEditable::TooLarge));
    let mut many = String::from("BEGIN:VCARD\r\nVERSION:3.0\r\nFN:A\r\n");
    for i in 0..2_001 {
        use std::fmt::Write as _;
        let _ = write!(many, "X-THING:{i}\r\n");
    }
    many.push_str("END:VCARD\r\n");
    assert_eq!(editable(many.as_bytes()), Err(NotEditable::TooLarge));
}
