//! Contacts: reading cards, folding and matching, and the owner-scoped
//! index (search, sort, completion, Recently Written To, the sender check).
//! The contacts sync against the DAV fake is tested in `dav/tests.rs`.

use base64::Engine as _;

use super::vcard::{
    dial_form, read_card, website, Birthday, Card, CardKind, CardProblem, CardVersion, LabelKind,
    PhotoProblem, ReadCard, Unreadable, MAX_LINES, MAX_PHOTO_BYTES, MAX_UNKNOWN_LISTED,
};
use super::{
    address_key, book_name, display_name, fold, index_row, letter_of, name_key, query_words,
    words_start, ContactQuery, ContactSort, SenderQuery, MAX_CLASH_ADDRESSES, MAX_CONTACTS_PAGE,
    MAX_QUERY_CHARS, MAX_QUERY_WORDS, MAX_RECENT, MAX_SENDERS, MAX_SENDER_CHARS,
};
use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
use crate::engine::{Engine, EngineLimits, Scope};
use crate::error::ErrorCode;
use crate::imap::fake::{FakeConfig, FakeServer};
use crate::imap::session::Connector;
use crate::model::{Account, AccountId, DavCollectionId, DavItemId, Paging};
use crate::owner::OwnerId;
use crate::secret::Secret;
use crate::smtp::client::SmtpConnector;
use crate::tls::TlsSource;
use crate::OwnerHandle;

/// A 1×1 PNG.
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

/// A vCard 3.0 of `lines` (CRLF).
fn vcard(lines: &[&str]) -> Vec<u8> {
    let mut out = String::from("BEGIN:VCARD\r\nVERSION:3.0\r\n");
    for line in lines {
        out.push_str(line);
        out.push_str("\r\n");
    }
    out.push_str("END:VCARD\r\n");
    out.into_bytes()
}

fn card(raw: &[u8]) -> Card {
    match read_card(raw, true) {
        ReadCard::Card(card) => *card,
        ReadCard::Unreadable(why) => panic!("unreadable: {why:?}"),
    }
}

fn unreadable(raw: &[u8]) -> Unreadable {
    match read_card(raw, true) {
        ReadCard::Unreadable(why) => why,
        ReadCard::Card(card) => panic!("read: {card:?}"),
    }
}

// ------------------------------------------------------------- reading

#[test]
fn versions_are_read_and_2_1_is_marked_old() {
    let v3 = card(&vcard(&["FN:Ada"]));
    assert_eq!((v3.version, v3.problem), (CardVersion::V3, None));
    let v4 = card(b"BEGIN:VCARD\r\nVERSION:4.0\r\nFN:Ada\r\nEND:VCARD\r\n");
    assert_eq!(v4.version, CardVersion::V4);
    let v21 = card(b"BEGIN:VCARD\r\nVERSION:2.1\r\nFN:Ada\r\nEND:VCARD\r\n");
    assert_eq!(
        (v21.version, v21.problem),
        (CardVersion::V21, Some(CardProblem::OldVersion))
    );
    // No version, bare LF line ends, a byte order mark, lower case.
    let other = card(b"\xEF\xBB\xBFbegin:vcard\nfn:Ada\nend:vcard\n");
    assert_eq!(other.version, CardVersion::Other);
    assert_eq!(other.formatted_name, "Ada");
}

#[test]
fn folded_lines_and_escapes_are_resolved() {
    let c = card(&vcard(&[
        "FN:Mira",
        " Okafor",
        "N:Okafor;Mira;Ann\\,Jo;Dr.;",
        "ORG:Okafor\\; Sons;Design",
        "TITLE:Head\\, Design",
        "NOTE:Line one\\nLine two\\n\\n\\n\\nLine three",
        "NICKNAME:,Mimi,Mi",
    ]));
    assert_eq!(c.formatted_name, "MiraOkafor");
    assert_eq!(c.name.family, "Okafor");
    assert_eq!(c.name.given, "Mira");
    // An escaped comma is part of the value, not a list separator.
    assert_eq!(c.name.additional, "Ann,Jo");
    assert_eq!(c.name.prefix, "Dr.");
    assert_eq!(c.company, "Okafor; Sons");
    assert_eq!(c.title, "Head, Design");
    // At most one empty line in a row.
    assert_eq!(c.note, "Line one\nLine two\n\nLine three");
    assert_eq!(c.nickname, "Mimi");
    // A fold may split a UTF-8 sequence: unfolding is on bytes.
    let mut raw = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Zo\xC3".to_vec();
    raw.extend_from_slice(b"\r\n \xABe\r\nEND:VCARD\r\n");
    assert_eq!(card(&raw).formatted_name, "Zo\u{00EB}e");
}

#[test]
fn labels_come_from_types_and_apple_labels() {
    let c = card(&vcard(&[
        "EMAIL;TYPE=INTERNET,WORK:work@example.org",
        "EMAIL;TYPE=home:home@example.org",
        "EMAIL:plain@example.org",
        "item1.EMAIL:studio@example.org",
        "item1.X-ABLabel:Studio",
        "item2.EMAIL:apple@example.org",
        "item2.X-ABLabel:_$!<Home>!$_",
        "TEL;TYPE=CELL:+44 20 7946 0958",
        "TEL;TYPE=WORK,FAX:020 7946 0000",
        "TEL;TYPE=iPhone:0151 2345",
    ]));
    let labels: Vec<(LabelKind, Option<String>)> = c
        .emails
        .iter()
        .map(|e| (e.label.kind, e.label.custom.clone()))
        .collect();
    assert_eq!(
        labels,
        [
            (LabelKind::Work, None),
            (LabelKind::Home, None),
            (LabelKind::Other, None),
            (LabelKind::Custom, Some("Studio".to_owned())),
            (LabelKind::Home, None),
        ]
    );
    let phones: Vec<LabelKind> = c.phones.iter().map(|p| p.label.kind).collect();
    assert_eq!(
        phones,
        [LabelKind::Mobile, LabelKind::Fax, LabelKind::Mobile]
    );
    // vCard 4.0 TYPE values and preferences: the preferred one first.
    let c = card(
        b"BEGIN:VCARD\r\nVERSION:4.0\r\nEMAIL;TYPE=home:b@example.org\r\n\
          EMAIL;TYPE=work;PREF=1:a@example.org\r\nTEL;VALUE=uri;TYPE=\"cell,voice\":tel:+1-555-0100;ext=5\r\nEND:VCARD\r\n",
    );
    assert_eq!(c.emails[0].address, "a@example.org");
    assert_eq!(c.emails[0].label.kind, LabelKind::Work);
    assert_eq!(c.phones[0].text, "+1-555-0100");
    assert_eq!(c.phones[0].dial.as_deref(), Some("+15550100"));
    assert_eq!(c.phones[0].label.kind, LabelKind::Mobile);
}

#[test]
fn several_emails_phones_and_addresses_are_kept() {
    let c = card(&vcard(&[
        "EMAIL:a@example.org",
        "EMAIL:mailto:b@example.org",
        "EMAIL:A@EXAMPLE.ORG",
        "EMAIL:not an address",
        "TEL:+49 151 2345 6789",
        "TEL:020 7946 0018 ext. 4",
        "ADR;TYPE=WORK:;Floor 2;12 Example Street;London;;EC1A 1AA;United Kingdom",
        "ADR;TYPE=HOME:;;1 Home Road\\nFlat 3;Berlin;BE;10115;Germany",
        "ADR:;;;;;;",
    ]));
    let emails: Vec<&str> = c.emails.iter().map(|e| e.address.as_str()).collect();
    // The duplicate (case ignored) is dropped; the bad one is not shown.
    assert_eq!(emails, ["a@example.org", "b@example.org"]);
    assert_eq!(c.unknown_count, 1);
    assert_eq!(c.phones[0].dial.as_deref(), Some("+4915123456789"));
    assert_eq!(c.phones[1].text, "020 7946 0018 ext. 4");
    assert_eq!(c.phones[1].dial, None);
    assert_eq!(c.addresses.len(), 2, "the empty address is left out");
    assert_eq!(c.addresses[0].street, "12 Example Street\nFloor 2");
    assert_eq!(c.addresses[0].locality, "London");
    assert_eq!(c.addresses[0].code, "EC1A 1AA");
    assert_eq!(c.addresses[0].country, "United Kingdom");
    assert_eq!(c.addresses[0].label.kind, LabelKind::Work);
    assert_eq!(c.addresses[1].street, "1 Home Road\nFlat 3");
    assert_eq!(c.addresses[1].region, "BE");
}

#[test]
fn birthdays_with_and_without_a_year() {
    let bday = |value: &str| card(&vcard(&[value])).birthday;
    let day = |year, month, day| Some(Birthday { year, month, day });
    assert_eq!(bday("BDAY:1988-04-21"), day(Some(1988), 4, 21));
    assert_eq!(bday("BDAY:19880421"), day(Some(1988), 4, 21));
    assert_eq!(bday("BDAY:1988-04-21T00:00:00Z"), day(Some(1988), 4, 21));
    assert_eq!(bday("BDAY:--0421"), day(None, 4, 21));
    assert_eq!(bday("BDAY:--04-21"), day(None, 4, 21));
    assert_eq!(
        bday("BDAY;X-APPLE-OMIT-YEAR=1604:1604-04-21"),
        day(None, 4, 21)
    );
    assert_eq!(bday("BDAY:2000-02-29"), day(Some(2000), 2, 29));
    for bad in [
        "BDAY:1999-02-29",
        "BDAY:1988-13-01",
        "BDAY:1988-04-31",
        "BDAY;VALUE=text:circa 1800",
        "BDAY:yesterday",
    ] {
        let c = card(&vcard(&[bad]));
        assert_eq!(c.birthday, None, "{bad}");
        assert_eq!(c.unknown_count, 1, "{bad}: counted as not shown");
    }
}

#[test]
fn the_name_falls_back_to_parts_company_and_address() {
    let name = |lines: &[&str]| display_name(&card(&vcard(lines)));
    assert_eq!(name(&["FN:Mira Okafor", "N:X;Y;;;"]), "Mira Okafor");
    assert_eq!(name(&["N:Okafor;Mira;;;"]), "Mira Okafor");
    assert_eq!(name(&["N:Okafor;;;;"]), "Okafor");
    assert_eq!(
        name(&["ORG:Example Bakery", "EMAIL:a@example.org"]),
        "Example Bakery"
    );
    assert_eq!(name(&["EMAIL:a@example.org"]), "a@example.org");
    assert_eq!(name(&["NOTE:nothing else"]), "");
}

#[test]
fn only_http_and_https_websites_are_kept() {
    let c = card(&vcard(&[
        "URL:https://okafor.example/",
        "URL:http://okafor.example/page?a=1",
        "URL:https://okafor.example/",
        "URL:javascript:alert(1)",
        "URL:data:text/html,<b>x</b>",
        "URL:ftp://okafor.example/",
        "URL:https://user:secret@okafor.example/",
        "URL:https://exa mple.org/",
    ]));
    assert_eq!(
        c.websites,
        ["https://okafor.example/", "http://okafor.example/page?a=1"]
    );
    assert_eq!(c.unknown_count, 5, "{:?}", c.unknown);
    assert_eq!(
        website("HTTPS://Okafor.Example"),
        Some("https://okafor.example/".into())
    );
    assert_eq!(website("https://okafor.example/\u{200B}"), None);
    assert_eq!(
        website(&format!("https://e.org/{}", "a".repeat(3000))),
        None
    );
}

#[test]
fn dial_forms_are_digits_only() {
    assert_eq!(
        dial_form("+44 (20) 7946-0958"),
        Some("+442079460958".into())
    );
    assert_eq!(dial_form("030/1234.56"), Some("030123456".into()));
    assert_eq!(dial_form("12"), None);
    assert_eq!(dial_form("020 7946 0018 ext. 4"), None);
    assert_eq!(dial_form("0800 FLOWERS"), None);
    assert_eq!(dial_form("12+34"), None);
    assert_eq!(dial_form("*31#123"), None);
    assert_eq!(dial_form(&"1".repeat(21)), None);
}

#[test]
fn photos_are_decoded_sniffed_and_capped() {
    let photo = |line: &str| {
        let c = card(&vcard(&[line]));
        assert!(c.has_photo);
        (c.photo.map(|p| (p.mime, p.bytes.len())), c.photo_problem)
    };
    let png = base64::engine::general_purpose::STANDARD
        .decode(PNG)
        .unwrap();
    assert_eq!(
        photo(&format!("PHOTO;ENCODING=b;TYPE=PNG:{PNG}")),
        (Some(("image/png", png.len())), None)
    );
    // The type comes from the bytes, not from what the card says.
    assert_eq!(
        photo(&format!("PHOTO;ENCODING=b;TYPE=JPEG:{PNG}"))
            .0
            .unwrap()
            .0,
        "image/png"
    );
    // vCard 4.0 data URI, padding left out.
    assert_eq!(
        photo(&format!(
            "PHOTO:data:image/png;base64,{}",
            PNG.trim_end_matches('=')
        ))
        .0,
        Some(("image/png", png.len()))
    );
    let svg = base64::engine::general_purpose::STANDARD
        .encode(b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>x</script></svg>");
    assert_eq!(
        photo(&format!("PHOTO;ENCODING=b;TYPE=SVG:{svg}")),
        (None, Some(PhotoProblem::NotPicture))
    );
    assert_eq!(
        photo(&format!("PHOTO:data:image/svg+xml;base64,{svg}")),
        (None, Some(PhotoProblem::NotPicture))
    );
    assert_eq!(
        photo("PHOTO;VALUE=uri:https://tracker.example/pixel.png"),
        (None, Some(PhotoProblem::Remote))
    );
    assert_eq!(
        photo("PHOTO;ENCODING=b:not*base64!"),
        (None, Some(PhotoProblem::Unreadable))
    );
    assert_eq!(
        photo("PHOTO:data:image/png,rawbytes"),
        (None, Some(PhotoProblem::Unreadable))
    );
    let huge = "A".repeat((MAX_PHOTO_BYTES + 16) / 3 * 4);
    assert_eq!(
        photo(&format!("PHOTO;ENCODING=b:{huge}")),
        (None, Some(PhotoProblem::TooLarge))
    );
    // A PNG header claiming an enormous picture.
    let mut big = png.clone();
    big[16..24].copy_from_slice(&[0, 0, 0x7F, 0xFF, 0, 0, 0x7F, 0xFF]);
    let big = base64::engine::general_purpose::STANDARD.encode(&big);
    assert_eq!(
        photo(&format!("PHOTO;ENCODING=b:{big}")),
        (None, Some(PhotoProblem::NotPicture))
    );
    // Without asking for the photo, nothing is decoded.
    let c = match read_card(&vcard(&[&format!("PHOTO;ENCODING=b:{PNG}")]), false) {
        ReadCard::Card(c) => c,
        ReadCard::Unreadable(why) => panic!("{why:?}"),
    };
    assert!(c.has_photo && c.photo.is_none() && c.photo_problem.is_none());
}

#[test]
fn fields_not_shown_are_counted_and_listed_up_to_a_cap() {
    let mut lines: Vec<String> = (0..MAX_UNKNOWN_LISTED + 10)
        .map(|i| format!("X-THING-{i}:value {i}"))
        .collect();
    lines.push("UID:kept-quietly".into());
    lines.push("REV:2024".into());
    lines.push("PRODID:-//Apple//EN".into());
    lines.push("not a content line".into());
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let c = card(&vcard(&refs));
    assert_eq!(
        usize::try_from(c.unknown_count).unwrap(),
        MAX_UNKNOWN_LISTED + 11
    );
    assert_eq!(c.unknown.len(), MAX_UNKNOWN_LISTED);
    // Names only, never values; a line that is no content line is counted
    // but not listed.
    assert_eq!(c.unknown[0], "X-THING-0");
    assert_eq!(c.unknown[1], "X-THING-1");
    assert!(c
        .unknown
        .iter()
        .all(|n| !n.contains(':') && !n.contains("value")));
    // Old encodings are not decoded: not shown, but counted.
    let c = card(&vcard(&[
        "FN;ENCODING=QUOTED-PRINTABLE:M=C3=BCller",
        "NOTE;CHARSET=ISO-8859-1:x",
    ]));
    assert_eq!(c.formatted_name, "");
    assert_eq!(c.unknown_count, 2);
    assert_eq!(c.unknown, ["FN", "NOTE"]);
    // The same field twice is listed once.
    let c = card(&vcard(&["item1.IMPP:xmpp:a@b", "IMPP:xmpp:c@d"]));
    assert_eq!(
        (c.unknown_count, c.unknown.clone()),
        (2, vec!["IMPP".to_owned()])
    );
}

#[test]
fn a_second_one_of_field_is_counted_as_not_shown() {
    let c = card(&vcard(&[
        "FN:Mira Okafor",
        "FN:Someone Else",
        "N:Okafor;Mira;;;",
        "N:Else;Someone;;;",
        "NICKNAME:Mi",
        "NICKNAME:Other",
        "ORG:Example Bakery",
        "ORG:Other Co",
        "TITLE:Baker",
        "TITLE:Boss",
        "NOTE:First note",
        "NOTE:Second note",
        "BDAY:1990-04-02",
        "BDAY:1991-05-03",
    ]));
    assert_eq!(c.formatted_name, "Mira Okafor");
    assert_eq!(c.name.given, "Mira");
    assert_eq!(c.nickname, "Mi");
    assert_eq!(c.company, "Example Bakery");
    assert_eq!(c.title, "Baker");
    assert_eq!(c.note, "First note");
    assert_eq!(c.birthday.map(|b| b.year), Some(Some(1990)));
    assert_eq!(c.unknown_count, 7);
    assert_eq!(
        c.unknown,
        ["FN", "N", "NICKNAME", "ORG", "TITLE", "NOTE", "BDAY"]
    );
}

/// Ten thousand addresses and labels: the entry cap is checked before
/// anything is worked out, and the labels are a bounded map, so reading
/// stays linear (S4).
#[test]
fn ten_thousand_addresses_and_labels_read_quickly() {
    let mut lines: Vec<String> = Vec::new();
    for i in 0..5_000 {
        lines.push(format!("item{i}.ADR:;;{i} Main St;Town;;;"));
        lines.push(format!("item{i}.X-ABLabel:Label {i}"));
    }
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let raw = vcard(&refs);
    let started = std::time::Instant::now();
    let c = card(&raw);
    let took = started.elapsed();
    assert_eq!(c.addresses.len(), super::vcard::MAX_ENTRIES);
    assert_eq!(c.addresses[0].label.custom.as_deref(), Some("Label 0"));
    assert_eq!(
        usize::try_from(c.unknown_count).unwrap(),
        5_000 - super::vcard::MAX_ENTRIES
    );
    assert!(took < std::time::Duration::from_secs(5), "took {took:?}");
    // The same with every line an address of one group.
    let lines: Vec<String> = (0..10_000)
        .map(|i| format!("item1.ADR:;;{i} Main St;Town;;;"))
        .collect();
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let started = std::time::Instant::now();
    let c = card(&vcard(&refs));
    assert_eq!(c.addresses.len(), super::vcard::MAX_ENTRIES);
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn hidden_and_control_characters_are_removed() {
    let c = card(&vcard(&[
        "FN:Mi\u{200B}ra\u{202E} Oka\u{0007}for",
        "ORG:\u{FEFF}Example\tBakery",
        "EMAIL:mi\u{200B}ra@example.org",
    ]));
    assert_eq!(c.formatted_name, "Mira Okafor");
    assert_eq!(c.company, "Example Bakery");
    assert!(c.emails.is_empty(), "an address with a hidden character");
    assert_eq!(c.unknown_count, 1);
}

#[test]
fn lists_are_marked() {
    assert_eq!(
        card(&vcard(&["FN:Team", "KIND:group"])).kind,
        CardKind::Group
    );
    assert_eq!(
        card(&vcard(&["FN:Team", "X-ADDRESSBOOKSERVER-KIND:group"])).kind,
        CardKind::Group
    );
    assert_eq!(card(&vcard(&["FN:Ada"])).kind, CardKind::Individual);
}

#[test]
fn list_members_are_read_in_both_forms() {
    use super::vcard::CardMember;
    let list = card(&vcard(&[
        "UID:urn:uuid:LIST-1",
        "KIND:group",
        "FN:Team",
        "MEMBER:urn:uuid:A-1",
        "MEMBER:mailto:guest%40example.net?subject=hi",
        "MEMBER:mailto:not an address",
        "MEMBER:sip:someone@example.org",
        "MEMBER:urn:uuid:a-1",
        "MEMBER:urn:uuid:",
        "MEMBER:urn:uuid:\u{200B}x",
    ]));
    assert_eq!(list.uid_key.as_deref(), Some("list-1"));
    assert_eq!(
        list.members,
        [
            CardMember::Card("a-1".into()),
            CardMember::Address("guest@example.net".into()),
            CardMember::Unusable,
            // Any other address is taken as a UID; it finds nothing.
            CardMember::Card("sip:someone@example.org".into()),
            CardMember::Unusable,
            CardMember::Unusable,
        ]
    );
    assert_eq!(list.member_count, 6);
    // Members are not fields WeMailIt cannot show.
    assert_eq!(list.unknown_count, 0);

    let apple = card(&vcard(&[
        "X-ADDRESSBOOKSERVER-KIND:group",
        "FN:Family",
        "X-ADDRESSBOOKSERVER-MEMBER:urn:uuid:b-2",
    ]));
    assert_eq!(apple.members, [CardMember::Card("b-2".into())]);

    // A person's MEMBER lines are no members.
    let person = card(&vcard(&["FN:Ada", "MEMBER:urn:uuid:x"]));
    assert_eq!(person.members.len(), 0);
    assert_eq!(person.member_count, 0);
}

#[test]
fn a_list_keeps_at_most_the_member_cap() {
    let mut lines = vec!["KIND:group".to_owned(), "FN:Big".to_owned()];
    for n in 0..super::vcard::MAX_MEMBERS + 5 {
        lines.push(format!("MEMBER:urn:uuid:m{n}"));
    }
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let big = card(&vcard(&refs));
    assert_eq!(big.members.len(), super::vcard::MAX_MEMBERS);
    assert_eq!(
        big.member_count,
        u32::try_from(super::vcard::MAX_MEMBERS + 5).unwrap()
    );
    let row = index_row(&vcard(&refs));
    assert!(row.is_group);
    assert_eq!(row.members.len(), super::vcard::MAX_MEMBERS);
}

#[test]
fn uid_keys_are_compared_without_case_or_urn() {
    use super::vcard::{uid_key, MAX_UID_CHARS};
    assert_eq!(uid_key("urn:uuid:ABC-1").as_deref(), Some("abc-1"));
    assert_eq!(uid_key(" abc-1 ").as_deref(), Some("abc-1"));
    assert_eq!(uid_key("a\\,b").as_deref(), Some("a,b"));
    assert_eq!(uid_key(""), None);
    assert_eq!(uid_key("a b"), None);
    assert_eq!(uid_key(&"x".repeat(MAX_UID_CHARS + 1)), None);
    assert!(uid_key(&"x".repeat(MAX_UID_CHARS)).is_some());
    // Never a panic on a short or multi-byte value.
    assert_eq!(uid_key("urn:uuid").as_deref(), Some("urn:uuid"));
    assert_eq!(uid_key("ü").as_deref(), Some("ü"));
}

#[test]
fn hostile_cards_are_unreadable_never_a_panic() {
    assert_eq!(unreadable(b""), Unreadable::NotVCard);
    assert_eq!(unreadable(b"FN:Ada\r\n"), Unreadable::NotVCard);
    assert_eq!(
        unreadable(b"BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n"),
        Unreadable::NotVCard
    );
    assert_eq!(
        unreadable(b"BEGIN:VCARD\r\nFN:\xFF\xFE\r\nEND:VCARD\r\n"),
        Unreadable::Encoding
    );
    assert_eq!(
        unreadable(&vcard(&["BEGIN:VCARD", "FN:Inner", "END:VCARD"])),
        Unreadable::Nested
    );
    assert_eq!(
        unreadable(&vcard(&["AGENT;BEGIN=x:y", "item1.BEGIN:VCARD"])),
        Unreadable::Nested
    );
    let many: Vec<&str> = std::iter::repeat_n("X-A:b", MAX_LINES).collect();
    assert_eq!(unreadable(&vcard(&many)), Unreadable::TooLong);
    // Long lines, many parameters, odd quoting: read, capped.
    let long = format!("FN:{}", "a".repeat(100_000));
    assert_eq!(
        card(&vcard(&[&long])).formatted_name.chars().count(),
        super::vcard::MAX_TEXT_CHARS
    );
    let params = format!("EMAIL{}:a@example.org", ";X=1".repeat(100));
    let quotes = "EMAIL;TYPE=\"work:a@example.org";
    let c = card(&vcard(&[
        &params,
        quotes,
        ":",
        ";;;",
        "\\",
        "N:;;;;;;;;;;;;",
    ]));
    assert_eq!(c.emails, []);
    // A continuation before BEGIN is not a card; a card cut short is read;
    // nothing after END counts.
    assert_eq!(
        unreadable(b" continued\r\nBEGIN:VCARD\r\nFN:Ada\r\n"),
        Unreadable::NotVCard
    );
    let c = card(b"BEGIN:VCARD\r\nFN:Ada\r\n");
    assert_eq!(c.formatted_name, "Ada");
    let c = card(b"BEGIN:VCARD\r\nFN:Ada\r\nEND:VCARD\r\nFN:Eve\r\n");
    assert_eq!(c.formatted_name, "Ada");
}

// ------------------------------------------------------------ matching

#[test]
fn folding_ignores_case_accents_spaces_and_hidden_characters() {
    assert_eq!(fold("  Zoë   MÜLLER "), "zoe muller");
    assert_eq!(fold("Straße Æsir Øre Łódź"), "strasse aesir ore lodz");
    assert_eq!(fold("Jose\u{0301}"), "jose");
    assert_eq!(fold("Mi\u{200B}ra\u{202E}"), "mira");
    assert_eq!(fold("Ðuro Þór"), "duro thor");
    assert_eq!(name_key("Mira  OKAFOR"), "miraokafor");
    assert_eq!(name_key("mira\u{00A0}okafor"), name_key("Mira Okafor"));
    assert_eq!(name_key("Zoë Adler"), name_key("zoe adler"));
    // Other alphabets are kept: a Cyrillic "а" is not a Latin "a".
    assert_ne!(name_key("P\u{0430}ypal"), name_key("Paypal"));
    // Cut so PostgreSQL can always index it, at a character boundary.
    let long = name_key(&"é".repeat(1500));
    assert!(long.len() <= crate::store::MAX_INDEXED_TEXT_BYTES);
    assert_eq!(long, "e".repeat(1500));
    let wide = name_key(&"ж".repeat(1500));
    assert_eq!(wide.len(), crate::store::MAX_INDEXED_TEXT_BYTES);
    assert_eq!(address_key("  Mira@Okafor.Example "), "mira@okafor.example");
    // ASCII only: a Kelvin sign or a Turkish dotted capital I is not "k"/"i".
    assert_ne!(address_key("\u{212A}im@example.org"), "kim@example.org");
    assert_ne!(address_key("\u{0130}da@example.org"), "ida@example.org");
}

/// One test vector of the fold, shared with the web client's fold.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct FoldVector {
    input: String,
    name_key: String,
    letter: String,
    note: String,
}

/// The vectors in `fold_vectors.json` (the web client checks its fold
/// against the same file): invisible characters, tag characters, variation
/// selectors, blank-rendering letters, fullwidth Latin, accents beyond
/// Latin-1 and Latin Extended-A.
#[test]
fn the_fold_meets_its_shared_test_vectors() {
    let vectors: Vec<FoldVector> =
        serde_json::from_str(include_str!("fold_vectors.json")).expect("fold_vectors.json");
    assert!(vectors.len() >= 20);
    for v in &vectors {
        assert_eq!(name_key(&v.input), v.name_key, "name key: {}", v.note);
        assert_eq!(letter_of(&fold(&v.input)), v.letter, "letter: {}", v.note);
    }
}

#[test]
fn letters_and_book_names() {
    assert_eq!(letter_of("mira"), "M");
    assert_eq!(letter_of("8th floor"), "#");
    assert_eq!(letter_of(""), "#");
    assert_eq!(letter_of("élan"), "#", "sort keys are folded first");
    assert_eq!(
        book_name(Some(" Personal\u{200B} "), "/x/personal/"),
        "Personal"
    );
    assert_eq!(book_name(None, "/dav/Contacts/Team%20Book/"), "Team Book");
    assert_eq!(book_name(Some(""), "/dav/Contacts/%FF/"), "%FF");
    assert_eq!(book_name(None, ""), "");
}

#[test]
fn the_personal_book_is_told_from_its_address_not_its_name() {
    use super::is_personal_href;
    let home = "/SOGo/dav/ada/Contacts/";
    assert!(is_personal_href("/SOGo/dav/ada/Contacts/personal/", home));
    assert!(is_personal_href("/SOGo/dav/ada/Contacts/personal", home));
    assert!(is_personal_href(
        "/SOGo/dav/ada/Contacts/personal/",
        "/SOGo/dav/ada/Contacts"
    ));
    // Percent-encoded letters are the same path.
    assert!(is_personal_href("/SOGo/dav/ada/Contacts/p%65rsonal/", home));
    for other in [
        "/SOGo/dav/ada/Contacts/Personal/",
        "/SOGo/dav/ada/Contacts/bob_personal/",
        "/SOGo/dav/ada/Contacts/personal2/",
        "/SOGo/dav/ada/Contacts/team/personal/",
        "/SOGo/dav/ada/Contactspersonal/",
        "/SOGo/dav/ada/Contacts/",
        "/SOGo/dav/bob/Contacts/personal/",
    ] {
        assert!(!is_personal_href(other, home), "{other}");
    }
}

#[test]
fn words_start_where_words_start() {
    let words = query_words("  MIR  oka ");
    assert_eq!(words, ["mir", "oka"]);
    assert!(words_start("Mira Okafor", &words));
    assert!(!words_start("Mira", &words));
    assert!(!words_start("Amira Okafor", &query_words("mir")));
    assert!(words_start("mira.home@example.net", &query_words("home")));
    assert!(words_start(
        "mira.home@example.net",
        &query_words("example")
    ));
    assert!(words_start("first-last+tag@x.org", &query_words("tag")));
    assert!(words_start("Zoë", &query_words("zoe")));
    assert_eq!(query_words(" \u{200B} "), Vec::<String>::new());
}

#[test]
fn the_index_row_holds_names_sort_keys_and_address_words() {
    let row = index_row(&vcard(&[
        "FN:Jonas Berg",
        "N:Berg;Jonas;;;",
        "ORG:Berg & Co",
        "EMAIL;TYPE=work:jonas.b+news@Berg.example",
        "EMAIL:jb@home.example",
    ]));
    assert!(!row.is_group);
    assert_eq!(row.name, "Jonas Berg");
    assert_eq!(row.name_last_first, "Berg, Jonas");
    assert_eq!(row.sort_first, "jonas");
    assert_eq!(row.sort_last, "berg");
    assert_eq!(row.name_key, "jonasberg");
    let keys: Vec<&str> = row.emails.iter().map(|e| e.key.as_str()).collect();
    assert_eq!(keys, ["jonas.b+news@berg.example", "jb@home.example"]);
    assert_eq!(row.emails[0].address, "jonas.b+news@Berg.example");
    assert_eq!(row.emails[0].label.kind, LabelKind::Work);
    assert_eq!(row.emails[0].search, " jonas b news berg example ");
    assert_eq!(row.email_count, 2);
    // Words, each once: never suffixes of an address.
    assert_eq!(row.name_text, " jonas berg & co ");
    assert_eq!(row.search_text, " jonas berg & co b news example jb home ");
    assert!(!row.search_text.contains("berg.example"));
    assert!(row.stored_bytes() > row.search_text.len());
    // No given name: the family name, then the company, then the name.
    let row = index_row(&vcard(&["ORG:Example Bakery"]));
    assert_eq!(
        (row.sort_first.as_str(), row.sort_last.as_str()),
        ("example bakery", "example bakery")
    );
    assert_eq!(row.name_last_first, "Example Bakery");
    // An unreadable card is indexed as nothing.
    let row = index_row(b"garbage");
    assert_eq!((row.name.as_str(), row.search_text.as_str()), ("", " "));
}

// ---------------------------------------------------------------- index

struct Env {
    _imap: FakeServer,
    engine: Scope,
    handle: OwnerHandle,
    account: Account,
    personal: DavCollectionId,
    team: DavCollectionId,
    hidden: DavCollectionId,
}

/// The cards of "Personal".
fn personal_cards() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        (
            "mira.vcf",
            vcard(&[
                "FN:Mira Okafor",
                "N:Okafor;Mira;;;",
                "ORG:Okafor Design",
                "EMAIL;TYPE=WORK:mira@okafor.example",
                "EMAIL;TYPE=HOME:mira.home@example.net",
            ]),
        ),
        (
            "jonas.vcf",
            vcard(&[
                "FN:Jonas Berg",
                "N:Berg;Jonas;;;",
                "EMAIL:jonas@berg.example",
            ]),
        ),
        (
            "zoe.vcf",
            vcard(&["FN:Zoë Adler", "N:Adler;Zoë;;;", "EMAIL:zoe@adler.example"]),
        ),
        (
            "floor.vcf",
            vcard(&["FN:8th Floor Reception", "EMAIL:reception@floor.example"]),
        ),
        (
            "list.vcf",
            vcard(&["FN:Team List", "KIND:group", "EMAIL:list@team.example"]),
        ),
        (
            "apple-list.vcf",
            vcard(&["FN:Apple List", "X-ADDRESSBOOKSERVER-KIND:group"]),
        ),
        (
            "many.vcf",
            vcard(&[
                "FN:Many Mails",
                "EMAIL:m1@many.example",
                "EMAIL:m2@many.example",
                "EMAIL:m3@many.example",
                "EMAIL:m4@many.example",
                "EMAIL:m5@many.example",
                "EMAIL:m6@many.example",
                "EMAIL:m7@many.example",
            ]),
        ),
    ]
}

fn caps() -> crate::store::DavCaps {
    let limits = EngineLimits::default();
    crate::store::DavCaps::new(
        crate::store::Cap {
            items: limits.max_dav_items_per_account,
            bytes: limits.max_dav_bytes_per_account,
        },
        crate::store::Cap {
            items: limits.max_dav_items_per_owner,
            bytes: limits.max_dav_bytes_per_owner,
        },
    )
}

/// An engine with one account and three address books: "Personal"
/// ([`personal_cards`]), a read-only "Team" (Ana) and a hidden one (Hidden
/// Person).
#[allow(clippy::too_many_lines)] // the whole fixture, read top to bottom
async fn env() -> Env {
    let imap = FakeServer::start(FakeConfig {
        user: "ada@example.org".into(),
        password: "pw".into(),
        ..FakeConfig::default()
    })
    .await;
    let engine = Engine::with_limits(
        Connector::for_tests(TlsSource::Platform, true),
        SmtpConnector::for_tests(TlsSource::Platform, true),
        EngineLimits::default(),
    );
    let handle = engine.for_owner(OwnerId::local());
    let mut config = AccountConfig::mailcow("Ada", "ada@example.org", "127.0.0.1");
    config.imap = ServerEndpoint::new("127.0.0.1", imap.port, TransportSecurity::None);
    config.smtp = ServerEndpoint::new("127.0.0.1", 2525, TransportSecurity::None);
    let account = handle
        .add_account(config, Secret::from("pw"))
        .await
        .unwrap();
    let id = account.id;
    let (personal, team, hidden) = engine
        .db_for_tests()
        .call(move |s| {
            let owner = OwnerId::local();
            let home = "/dav/card/";
            let book = |slug: &str, name: &str, read_only: bool| {
                let mut found = crate::dav::discover::FoundCollection::for_tests(
                    home,
                    &format!("{home}{slug}/"),
                );
                found.display_name = Some(name.to_owned());
                found.components = Vec::new();
                found.read_only = read_only;
                found
            };
            let books = s
                .replace_dav_collections(
                    &owner,
                    id,
                    crate::dav::DavKind::Contacts,
                    "127.0.0.1",
                    &[
                        book("personal", "Personal", false),
                        book("team", "Team", true),
                        book("hidden", "Hidden", false),
                    ],
                    caps().account,
                )?
                .unwrap();
            let by = |slug: &str| {
                books
                    .iter()
                    .find(|b| b.href.ends_with(&format!("/{slug}/")))
                    .unwrap()
                    .id
            };
            let (personal, team, hidden) = (by("personal"), by("team"), by("hidden"));
            let put = |s: &mut crate::store::Store,
                       book: DavCollectionId,
                       slug: &str,
                       cards: &[(&str, Vec<u8>)]| {
                let hrefs: Vec<String> = cards
                    .iter()
                    .map(|(name, _)| format!("{home}{slug}/{name}"))
                    .collect();
                let indexes: Vec<crate::store::ItemIndex> = cards
                    .iter()
                    .map(|(_, raw)| crate::store::ItemIndex::of(crate::dav::DavKind::Contacts, raw))
                    .collect();
                let items: Vec<crate::store::NewItem<'_>> = cards
                    .iter()
                    .zip(&hrefs)
                    .zip(&indexes)
                    .map(|(((_, raw), href), index)| crate::store::NewItem {
                        href,
                        key: href,
                        etag: None,
                        raw,
                        index,
                    })
                    .collect();
                s.store_dav_items(&owner, id, book, "127.0.0.1", &items, caps())
                    .map(|stored| assert_eq!(stored.unwrap().stored as usize, cards.len()))
            };
            put(s, personal, "personal", &personal_cards())?;
            put(
                s,
                team,
                "team",
                &[(
                    "ana.vcf",
                    vcard(&["FN:Ana Lima", "N:Lima;Ana;;;", "EMAIL:ana@lima.example"]),
                )],
            )?;
            put(
                s,
                hidden,
                "hidden",
                &[(
                    "hidden.vcf",
                    vcard(&["FN:Hidden Person", "EMAIL:hidden@example.org"]),
                )],
            )?;
            s.set_dav_collection_shown(&owner, hidden, false)?;
            Ok((personal, team, hidden))
        })
        .await
        .unwrap();
    Env {
        _imap: imap,
        engine,
        handle,
        account,
        personal,
        team,
        hidden,
    }
}

fn query(text: &str) -> ContactQuery {
    ContactQuery {
        text: text.to_owned(),
        limit: 50,
        ..ContactQuery::default()
    }
}

impl Env {
    async fn names(&self, q: ContactQuery) -> Vec<String> {
        self.handle
            .contacts(q)
            .await
            .unwrap()
            .items
            .into_iter()
            .map(|c| c.name)
            .collect()
    }

    async fn id_of(&self, text: &str) -> DavItemId {
        self.handle.contacts(query(text)).await.unwrap().items[0].id
    }

    async fn record(&self, recipients: &[(&str, Option<&str>)], at: i64) {
        let owner = OwnerId::local();
        let id = self.account.id;
        let recipients: Vec<(String, Option<String>)> = recipients
            .iter()
            .map(|(a, n)| ((*a).to_owned(), n.map(str::to_owned)))
            .collect();
        self.engine
            .db_for_tests()
            .call(move |s| s.record_recent(&owner, id, &recipients, at))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn address_books_list_only_shown_books_with_their_contacts() {
    let env = env().await;
    let all = env.handle.address_books().await.unwrap();
    assert_eq!(all.len(), 1);
    let books: Vec<(&str, bool, bool, u32)> = all[0]
        .books
        .iter()
        .map(|b| (b.name.as_str(), b.read_only, b.personal, b.contacts))
        .collect();
    // Lists are counted (round three); the hidden book is not listed; the book at
    // `<home>/personal/` is the account's own.
    assert_eq!(
        books,
        [("Personal", false, true, 7), ("Team", true, false, 1)]
    );
    assert_eq!(all[0].sync.contacts, 8);
    assert_eq!(all[0].sync.state, super::ContactsSyncState::Idle);
}

#[tokio::test]
async fn search_matches_word_starts_of_names_addresses_and_companies() {
    let env = env().await;
    for (text, expect) in [
        ("mir", vec!["Mira Okafor"]),
        ("MIRA okafor", vec!["Mira Okafor"]),
        ("okafor des", vec!["Mira Okafor"]),
        ("zoe", vec!["Zoë Adler"]),
        ("ZOË", vec!["Zoë Adler"]),
        ("berg.example", vec!["Jonas Berg"]),
        ("home", vec!["Mira Okafor"]),
        ("lima", vec!["Ana Lima"]),
        ("ira", vec![]),
        ("list", vec!["Apple List", "Team List"]),
        ("hidden", vec![]),
        ("mira jonas", vec![]),
    ] {
        assert_eq!(env.names(query(text)).await, expect, "{text}");
    }
    // A book of its own; the hidden book is "not found".
    let team = ContactQuery {
        book: Some(env.team),
        ..query("")
    };
    let page = env.handle.contacts(team).await.unwrap();
    assert_eq!(page.total, 1);
    assert!(page.items[0].read_only);
    for q in [
        ContactQuery {
            book: Some(env.hidden),
            ..query("")
        },
        ContactQuery {
            book: Some(DavCollectionId(9_999)),
            ..query("")
        },
        ContactQuery {
            account: Some(AccountId(9_999)),
            ..query("")
        },
    ] {
        let err = env.handle.contacts(q).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
    }
    let mine = ContactQuery {
        account: Some(env.account.id),
        book: Some(env.personal),
        ..query("")
    };
    assert_eq!(env.handle.contacts(mine).await.unwrap().total, 7);
}

#[tokio::test]
async fn contacts_are_sorted_by_first_or_last_name_with_letters() {
    let env = env().await;
    let page = env.handle.contacts(query("")).await.unwrap();
    let listed: Vec<(&str, &str)> = page
        .items
        .iter()
        .map(|c| (c.listed_name.as_str(), c.letter.as_str()))
        .collect();
    assert_eq!(
        listed,
        [
            ("Ana Lima", "A"),
            ("Apple List", "A"),
            ("Jonas Berg", "J"),
            ("Many Mails", "M"),
            ("Mira Okafor", "M"),
            ("Team List", "T"),
            ("Zoë Adler", "Z"),
            ("8th Floor Reception", "#"),
        ]
    );
    let by_last = ContactQuery {
        sort: ContactSort::LastName,
        ..query("")
    };
    let page = env.handle.contacts(by_last).await.unwrap();
    let listed: Vec<(&str, &str)> = page
        .items
        .iter()
        .map(|c| (c.listed_name.as_str(), c.letter.as_str()))
        .collect();
    assert_eq!(
        listed,
        [
            ("Adler, Zoë", "A"),
            ("Apple List", "A"),
            ("Berg, Jonas", "B"),
            ("Lima, Ana", "L"),
            ("Many Mails", "M"),
            ("Okafor, Mira", "O"),
            ("Team List", "T"),
            ("8th Floor Reception", "#"),
        ]
    );
    assert_eq!(page.items[5].email.as_deref(), Some("mira@okafor.example"));
    assert_eq!(page.items[5].company, "Okafor Design");
}

#[tokio::test]
async fn pages_and_limits_are_bounded() {
    let env = env().await;
    let page = env
        .handle
        .contacts(ContactQuery {
            offset: 4,
            limit: 4,
            ..query("")
        })
        .await
        .unwrap();
    assert_eq!((page.total, page.offset, page.items.len()), (8, 4, 4));
    let past = ContactQuery {
        offset: 100,
        ..query("")
    };
    assert_eq!(env.handle.contacts(past).await.unwrap().items, []);
    let invalid = [
        ContactQuery {
            limit: 0,
            ..query("")
        },
        ContactQuery {
            limit: MAX_CONTACTS_PAGE + 1,
            ..query("")
        },
        query(&"a".repeat(MAX_QUERY_CHARS + 1)),
        query(&"a ".repeat(MAX_QUERY_WORDS + 1)),
    ];
    for q in invalid {
        let err = env.handle.contacts(q.clone()).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput, "{q:?}");
    }
    let ok = ContactQuery {
        limit: MAX_CONTACTS_PAGE,
        ..query(&"a".repeat(MAX_QUERY_CHARS))
    };
    assert_eq!(env.handle.contacts(ok).await.unwrap().total, 0);
    for text in [
        "a".repeat(MAX_QUERY_CHARS + 1),
        "a ".repeat(MAX_QUERY_WORDS + 1),
    ] {
        let err = env.handle.complete_addresses(text, 5).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
    }
}

#[tokio::test]
async fn one_contact_is_read_with_its_card_and_its_lists() {
    let env = env().await;
    let mira = env.id_of("mira").await;
    let contact = env.handle.contact(mira).await.unwrap();
    assert_eq!(contact.book_name, "Personal");
    assert_eq!(contact.summary.name, "Mira Okafor");
    assert!(!contact.summary.list);
    let card = contact.card.unwrap();
    assert_eq!(card.emails.len(), 2);
    // Lists are read (round three); stored without a version here, they
    // cannot be changed; hidden books' contacts are "not found", like
    // missing ones.
    let (personal, hidden) = (env.personal, env.hidden);
    let (lists, hidden_ids): (Vec<DavItemId>, Vec<DavItemId>) = env
        .engine
        .db_for_tests()
        .call(move |s| {
            let lists = s
                .dav_items(&OwnerId::local(), personal, Paging::first(50))?
                .into_iter()
                .filter(|i| i.href.contains("list"))
                .map(|i| i.id)
                .collect();
            let hidden = s
                .dav_items(&OwnerId::local(), hidden, Paging::first(50))?
                .into_iter()
                .map(|i| i.id)
                .collect();
            Ok((lists, hidden))
        })
        .await
        .unwrap();
    assert_eq!(lists.len(), 2);
    for id in lists {
        let list = env.handle.contact(id).await.unwrap();
        assert!(list.summary.list);
        assert_eq!(
            list.editable,
            Err(crate::contacts::edit::NotEditable::NoVersion)
        );
        assert!(list.list.is_some());
    }
    assert_eq!(hidden_ids.len(), 1);
    for id in hidden_ids.into_iter().chain([DavItemId(9_999)]) {
        let err = env.handle.contact(id).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound, "{id:?}");
    }
}

#[tokio::test]
async fn the_raw_card_is_kept_byte_for_byte() {
    let env = env().await;
    let personal = env.personal;
    let stored: Vec<(String, Vec<u8>)> = env
        .engine
        .db_for_tests()
        .call(move |s| {
            Ok(s.dav_items(&OwnerId::local(), personal, Paging::first(50))?
                .into_iter()
                .map(|i| (i.href, i.raw))
                .collect())
        })
        .await
        .unwrap();
    for (name, raw) in personal_cards() {
        let found = stored
            .iter()
            .find(|(href, _)| href.ends_with(name))
            .unwrap();
        assert_eq!(found.1, raw, "{name}");
    }
}

#[tokio::test]
async fn completion_offers_contacts_then_recently_written_to() {
    let env = env().await;
    // Nothing typed: nothing offered.
    let none = env.handle.complete_addresses("  ".into(), 5).await.unwrap();
    assert!(none.contacts.is_empty() && none.recent.is_empty());
    // Each address of a contact is its own suggestion; the label only when
    // the contact has several.
    let mi = env.handle.complete_addresses("mi".into(), 5).await.unwrap();
    let got: Vec<(&str, Option<LabelKind>, &str)> = mi
        .contacts
        .iter()
        .map(|c| {
            (
                c.address.as_str(),
                c.label.as_ref().map(|l| l.kind),
                c.book_name.as_str(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("mira@okafor.example", Some(LabelKind::Work), "Personal"),
            ("mira.home@example.net", Some(LabelKind::Home), "Personal"),
        ]
    );
    let jonas = env
        .handle
        .complete_addresses("jon".into(), 5)
        .await
        .unwrap();
    assert_eq!(jonas.contacts[0].label, None);
    // Lists and hidden books are not offered.
    for text in ["team", "list", "hidden"] {
        let found = env.handle.complete_addresses(text.into(), 5).await.unwrap();
        assert!(found.contacts.is_empty(), "{text}: {found:?}");
    }

    // Written to lately first; recent addresses that are contacts are not
    // offered twice.
    env.record(
        &[
            ("Jonas@Berg.example", None),
            ("sam@writer.example", Some("Sam Writer")),
        ],
        1_000,
    )
    .await;
    env.record(&[("ana@lima.example", Some("Ana"))], 2_000)
        .await;
    let all = env
        .handle
        .complete_addresses("example".into(), 10)
        .await
        .unwrap();
    let order: Vec<(&str, Option<i64>)> = all
        .contacts
        .iter()
        .map(|c| (c.address.as_str(), c.last_sent_at))
        .collect();
    assert_eq!(order[0], ("ana@lima.example", Some(2_000)));
    assert_eq!(order[1], ("jonas@berg.example", Some(1_000)));
    assert!(order[2..].iter().all(|(_, at)| at.is_none()));
    assert_eq!(all.recent.len(), 1);
    assert_eq!(all.recent[0].address, "sam@writer.example");
    assert_eq!(all.recent[0].name.as_deref(), Some("Sam Writer"));
    assert_eq!(all.recent[0].last_sent_at, 1_000);
    let sam = env
        .handle
        .complete_addresses("writer".into(), 5)
        .await
        .unwrap();
    assert_eq!(sam.contacts, []);
    assert_eq!(sam.recent.len(), 1);
    let jonas = env
        .handle
        .complete_addresses("jonas".into(), 5)
        .await
        .unwrap();
    assert!(
        jonas.recent.is_empty(),
        "a contact's address is not recent too"
    );

    // The limit is clamped to 1..=MAX_COMPLETIONS.
    let one = env
        .handle
        .complete_addresses("example".into(), 0)
        .await
        .unwrap();
    assert_eq!(one.contacts.len(), 1);
    let many = env
        .handle
        .complete_addresses("example".into(), 1_000)
        .await
        .unwrap();
    assert_eq!(many.contacts.len(), super::MAX_COMPLETIONS);
}

#[tokio::test]
async fn recently_written_to_keeps_the_last_500_and_forgets_on_request() {
    let env = env().await;
    let many: Vec<String> = (0..MAX_RECENT + 20)
        .map(|i| format!("r{i}@recent.example"))
        .collect();
    for (i, address) in many.iter().enumerate() {
        env.record(&[(address.as_str(), None)], i64::try_from(i).unwrap())
            .await;
    }
    // The oldest went.
    let oldest = env.handle.complete_addresses("r0".into(), 5).await.unwrap();
    assert_eq!(oldest.recent, []);
    let newest = env
        .handle
        .complete_addresses(format!("r{}", MAX_RECENT + 19), 5)
        .await
        .unwrap();
    assert_eq!(newest.recent.len(), 1);
    // A later send to the same address keeps one row, the newest time.
    env.record(&[("R519@Recent.Example", Some("Later"))], 10_000)
        .await;
    let again = env
        .handle
        .complete_addresses("r519".into(), 5)
        .await
        .unwrap();
    assert_eq!(again.recent.len(), 1);
    assert_eq!(again.recent[0].last_sent_at, 10_000);
    assert_eq!(again.recent[0].name.as_deref(), Some("Later"));
    // Forget one (case ignored), then everything.
    assert_eq!(
        env.handle
            .forget_recent(Some("r519@RECENT.example".into()))
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        env.handle
            .forget_recent(Some("r519@recent.example".into()))
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        env.handle.forget_recent(None).await.unwrap(),
        u32::try_from(MAX_RECENT - 1).unwrap()
    );
    for bad in [String::new(), "  ".into(), "a".repeat(MAX_SENDER_CHARS + 1)] {
        let err = env.handle.forget_recent(Some(bad)).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
    }
    // Contacts are never touched by forgetting.
    assert_eq!(env.handle.contacts(query("")).await.unwrap().total, 8);
}

#[tokio::test]
async fn recents_are_recorded_only_for_the_owners_account() {
    let env = env().await;
    let owner = OwnerId::new("user:mallory").unwrap();
    let id = env.account.id;
    env.engine
        .db_for_tests()
        .call(move |s| s.record_recent(&owner, id, &[("x@evil.example".to_owned(), None)], 5))
        .await
        .unwrap();
    assert_eq!(env.handle.forget_recent(None).await.unwrap(), 0);
}

#[tokio::test]
async fn the_sender_check_finds_saved_names_and_look_alikes() {
    let env = env().await;
    let ask = |address: &str, name: Option<&str>| SenderQuery {
        address: address.to_owned(),
        name: name.map(str::to_owned),
    };
    let found = env
        .handle
        .check_senders(vec![
            ask("MIRA@okafor.example", Some("M.")),
            ask("mira@lookalike.example", Some("  mira   OKAFOR ")),
            ask("mira.home@example.net", Some("Jonas Berg")),
            ask("nobody@example.org", Some("Zoe Adler")),
            ask("nobody@example.org", Some("Zo\u{200B}ë Ad\u{202E}ler")),
            ask("nobody@example.org", Some("P\u{0430}ypal")),
            ask("list@team.example", Some("Team List")),
            ask("hidden@example.org", Some("Hidden Person")),
            ask("nobody@example.org", Some("Many Mails")),
            ask("nobody@example.org", None),
            ask("nobody@example.org", Some(" ")),
        ])
        .await
        .unwrap();
    assert_eq!(found.len(), 11);
    let saved = found[0].saved.as_ref().unwrap();
    assert_eq!(
        (saved.name.as_str(), saved.book_name.as_str()),
        ("Mira Okafor", "Personal")
    );
    assert_eq!(found[0].address, "MIRA@okafor.example");
    assert!(found[0].name_clash.is_none());
    let clash = found[1].name_clash.as_ref().unwrap();
    assert!(found[1].saved.is_none());
    assert_eq!(clash.name, "Mira Okafor");
    assert_eq!(
        clash.addresses,
        ["mira@okafor.example", "mira.home@example.net"]
    );
    // Saved: the name given does not matter.
    assert!(found[2].saved.is_some() && found[2].name_clash.is_none());
    assert_eq!(found[3].name_clash.as_ref().unwrap().name, "Zoë Adler");
    assert_eq!(found[4].name_clash.as_ref().unwrap().name, "Zoë Adler");
    // Another alphabet is another name (the client warns about mixing).
    assert!(found[5].name_clash.is_none());
    // Lists and hidden books are not contacts here either.
    assert!(found[6].saved.is_none() && found[6].name_clash.is_none());
    assert!(found[7].saved.is_none() && found[7].name_clash.is_none());
    assert_eq!(
        found[8].name_clash.as_ref().unwrap().addresses.len(),
        MAX_CLASH_ADDRESSES
    );
    assert!(found[9].name_clash.is_none() && found[10].name_clash.is_none());

    // Bounded.
    let too_many = vec![ask("a@example.org", None); MAX_SENDERS + 1];
    let err = env.handle.check_senders(too_many).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let long = "a".repeat(MAX_SENDER_CHARS + 1);
    for q in [ask(&long, None), ask("a@example.org", Some(&long))] {
        let err = env.handle.check_senders(vec![q]).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
    }
    assert!(env
        .handle
        .check_senders(vec![ask("a@example.org", None); MAX_SENDERS])
        .await
        .is_ok());
}

#[tokio::test]
async fn a_handle_restricted_to_another_server_sees_no_contacts() {
    let env = env().await;
    let other = env
        .engine
        .for_owner(OwnerId::local())
        .restricted_to_imap("imap.elsewhere.example");
    assert_eq!(other.address_books().await.unwrap(), []);
    assert_eq!(other.contacts(query("")).await.unwrap().total, 0);
    let mira = env.id_of("mira").await;
    assert_eq!(
        other.contact(mira).await.unwrap_err().code,
        ErrorCode::NotFound
    );
    let completion = other.complete_addresses("mira".into(), 5).await.unwrap();
    assert_eq!(completion.contacts, []);
    let senders = other
        .check_senders(vec![SenderQuery {
            address: "mira@okafor.example".into(),
            name: Some("Mira Okafor".into()),
        }])
        .await
        .unwrap();
    assert!(senders[0].saved.is_none() && senders[0].name_clash.is_none());
    let err = other.contacts_sync(env.account.id).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}

impl Env {
    /// Stores `cards` (file name, card) in `book` within `caps`: how many
    /// were stored, and the cap that left some out.
    async fn put(
        &self,
        book: DavCollectionId,
        cards: Vec<(String, Vec<u8>)>,
        caps: crate::store::DavCaps,
    ) -> (u32, Option<crate::dav::DavStorageLimit>) {
        let id = self.account.id;
        self.engine
            .db_for_tests()
            .call(move |s| {
                let hrefs: Vec<String> = cards
                    .iter()
                    .map(|(name, _)| format!("/dav/card/extra/{book}/{name}", book = book.0))
                    .collect();
                let indexes: Vec<crate::store::ItemIndex> = cards
                    .iter()
                    .map(|(_, raw)| crate::store::ItemIndex::of(crate::dav::DavKind::Contacts, raw))
                    .collect();
                let items: Vec<crate::store::NewItem<'_>> = cards
                    .iter()
                    .zip(&hrefs)
                    .zip(&indexes)
                    .map(|(((_, raw), href), index)| crate::store::NewItem {
                        href,
                        key: href,
                        etag: None,
                        raw,
                        index,
                    })
                    .collect();
                let stored = s
                    .store_dav_items(&OwnerId::local(), id, book, "127.0.0.1", &items, caps)?
                    .unwrap();
                Ok((stored.stored, stored.limit))
            })
            .await
            .unwrap()
    }
}

/// A card built to bloat the index (S1): long names with many words, the
/// most addresses a card keeps, each long and full of separators.
fn hostile_card() -> Vec<u8> {
    let words: Vec<String> = (0..300).map(|i| format!("w{i}")).collect();
    let long_name = words.join(" ");
    let mut lines = vec![
        format!("FN:{long_name}"),
        format!("N:{long_name};{long_name};{long_name};;"),
        format!("NICKNAME:{long_name}"),
        format!("ORG:{long_name}"),
    ];
    for i in 0..super::vcard::MAX_ENTRIES {
        let local: Vec<String> = (0..30).map(|j| format!("p{i}x{j}")).collect();
        lines.push(format!("EMAIL:{}@a.b.c.d.e.f{i}.example", local.join(".")));
    }
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    vcard(&refs)
}

#[test]
fn the_index_of_a_hostile_card_is_capped() {
    let raw = hostile_card();
    let row = index_row(&raw);
    assert!(row.name_text.len() <= super::MAX_NAME_TEXT_BYTES);
    assert!(row.search_text.len() <= super::MAX_SEARCH_TEXT_BYTES);
    assert_eq!(row.emails.len(), super::MAX_INDEXED_ADDRESSES);
    assert_eq!(row.email_count, super::vcard::MAX_ENTRIES);
    // Each word once: the index is not a multiple of the card.
    assert!(
        row.stored_bytes() < raw.len() * 2,
        "{} index bytes for a {} byte card",
        row.stored_bytes(),
        raw.len()
    );
}

#[tokio::test]
async fn index_bytes_count_toward_the_storage_caps() {
    let env = env().await;
    let raw = hostile_card();
    // The index, and the file name it keeps (for SOGo lists).
    let index = index_row(&raw).stored_bytes() + "big.vcf".len();
    // An account cap the card alone fits in, but not with its index.
    let in_use: i64 = env
        .engine
        .db_for_tests()
        .call(|s| {
            Ok(s.dav_totals()?
                .iter()
                .map(|(_, (_, bytes), _)| *bytes)
                .sum::<i64>())
        })
        .await
        .unwrap();
    let in_use = u64::try_from(in_use).unwrap();
    let mut tight = caps();
    tight.account.bytes = in_use + u64::try_from(raw.len() + index / 2).unwrap();
    let (stored, limit) = env
        .put(env.personal, vec![("big.vcf".into(), raw.clone())], tight)
        .await;
    assert_eq!(
        (stored, limit),
        (0, Some(crate::dav::DavStorageLimit::Account))
    );
    // With room for both it is stored, and counted with its index.
    let (stored, _) = env
        .put(env.personal, vec![("big.vcf".into(), raw.clone())], caps())
        .await;
    assert_eq!(stored, 1);
    let totals = env
        .engine
        .db_for_tests()
        .call(|s| s.dav_totals())
        .await
        .unwrap();
    for (_, running, counted) in &totals {
        assert_eq!(running, counted, "running totals agree with the items");
    }
    let after: i64 = totals.iter().map(|(_, (_, bytes), _)| *bytes).sum();
    assert_eq!(
        u64::try_from(after).unwrap(),
        in_use + u64::try_from(raw.len() + index).unwrap()
    );
}

#[tokio::test]
async fn completion_ranks_before_the_cut_matches_every_indexed_name_and_reads_no_card() {
    let env = env().await;
    // More than 200 contacts matching a short query, all sorting alike.
    let many: Vec<(String, Vec<u8>)> = (0..300)
        .map(|i| {
            (
                format!("mia{i}.vcf"),
                vcard(&[
                    &format!("FN:Mia Many{i:03}"),
                    &format!("N:Many{i:03};Mia;;;"),
                    &format!("EMAIL:mia{i}@many.example"),
                ]),
            )
        })
        .collect();
    let (stored, _) = env.put(env.personal, many, caps()).await;
    assert_eq!(stored, 300);
    // Written to lately: the last one, which sorts after the first 200.
    env.record(&[("mia299@many.example", None)], 5_000).await;
    let found = env.handle.complete_addresses("mi".into(), 5).await.unwrap();
    assert_eq!(found.contacts[0].address, "mia299@many.example");
    assert_eq!(found.contacts[0].last_sent_at, Some(5_000));
    assert_eq!(found.contacts.len(), 5);

    // The nickname and the middle name match too (the words indexed).
    let bob = vcard(&[
        "FN:Robert Smith",
        "N:Smith;Robert;Quincy;;",
        "NICKNAME:Bobby",
        "EMAIL:robert@smith.example",
    ]);
    env.put(env.personal, vec![("bob.vcf".into(), bob)], caps())
        .await;
    for text in [
        "bobby",
        "quincy",
        "rob smi",
        "bob robert@smith",
        "smith.example",
    ] {
        let found = env.handle.complete_addresses(text.into(), 5).await.unwrap();
        let addresses: Vec<&str> = found.contacts.iter().map(|c| c.address.as_str()).collect();
        assert_eq!(addresses, ["robert@smith.example"], "{text}");
    }
    let found = env
        .handle
        .complete_addresses("bobby nomatch".into(), 5)
        .await
        .unwrap();
    assert_eq!(found.contacts.len(), 0);

    // No card is read: spoil every stored card; the answers stay.
    let before = env
        .handle
        .complete_addresses("mira".into(), 5)
        .await
        .unwrap();
    let senders = vec![
        SenderQuery {
            address: "mira@okafor.example".into(),
            name: None,
        },
        SenderQuery {
            address: "x@lookalike.example".into(),
            name: Some("Mira Okafor".into()),
        },
    ];
    let checked = env.handle.check_senders(senders.clone()).await.unwrap();
    let id = env.account.id;
    env.engine
        .db_for_tests()
        .call(move |s| s.spoil_cards(id))
        .await
        .unwrap();
    assert_eq!(
        env.handle
            .complete_addresses("mira".into(), 5)
            .await
            .unwrap(),
        before
    );
    assert_eq!(env.handle.check_senders(senders).await.unwrap(), checked);
    assert_eq!(
        checked[1].name_clash.as_ref().unwrap().addresses,
        ["mira@okafor.example", "mira.home@example.net"]
    );
}

#[tokio::test]
async fn the_sender_check_prefers_own_books_and_refuses_hidden_characters() {
    let env = env().await;
    let ask = |address: &str| SenderQuery {
        address: address.to_owned(),
        name: Some("Mira Okafor".to_owned()),
    };
    // Only in the read-only Team book: said so.
    let ana = env
        .handle
        .check_senders(vec![ask("ana@lima.example")])
        .await
        .unwrap();
    let saved = ana[0].saved.as_ref().unwrap();
    assert_eq!((saved.book_name.as_str(), saved.read_only), ("Team", true));
    // Also saved in the person's own book: that one is answered.
    env.put(
        env.personal,
        vec![(
            "ana-own.vcf".into(),
            vcard(&["FN:Ana (mine)", "EMAIL:ana@lima.example"]),
        )],
        caps(),
    )
    .await;
    let ana = env
        .handle
        .check_senders(vec![ask("ana@lima.example")])
        .await
        .unwrap();
    let saved = ana[0].saved.as_ref().unwrap();
    assert_eq!(
        (
            saved.name.as_str(),
            saved.book_name.as_str(),
            saved.read_only
        ),
        ("Ana (mine)", "Personal", false)
    );
    // A hidden character or a look-alike letter in the address is never
    // the saved address: the name given is then checked as a look-alike.
    for address in [
        "mi\u{200B}ra@okafor.example",
        "mira@okafor.example\u{FEFF}",
        "\u{041C}ira@okafor.example",
        "mira@o\u{212A}afor.example",
    ] {
        let found = env.handle.check_senders(vec![ask(address)]).await.unwrap();
        assert!(found[0].saved.is_none(), "{address:?}");
        assert_eq!(
            found[0].name_clash.as_ref().map(|c| c.name.as_str()),
            Some("Mira Okafor"),
            "{address:?}"
        );
    }
    // Invisible characters in the name given do not hide a look-alike.
    for name in [
        "Mira\u{E0061} Okafor",
        "Mira\u{FE0F} Okafor",
        "\u{3164}Mira Okafor",
        "\u{FF2D}ira Okafor",
        "Mira\u{2800}Okafor",
    ] {
        let found = env
            .handle
            .check_senders(vec![SenderQuery {
                address: "x@elsewhere.example".into(),
                name: Some(name.to_owned()),
            }])
            .await
            .unwrap();
        assert!(found[0].name_clash.is_some(), "{name:?}");
    }
}

#[tokio::test]
async fn recents_are_kept_per_account_and_go_with_the_mail_host() {
    let env = env().await;
    let owner = OwnerId::local();
    let mut second = AccountConfig::mailcow("Ada", "ada2@example.org", "127.0.0.1");
    second.imap = ServerEndpoint::new("127.0.0.1", 1, TransportSecurity::None);
    let other = env
        .engine
        .db_for_tests()
        .call({
            let owner = owner.clone();
            move |s| s.insert_account(&owner, &second, 10)
        })
        .await
        .unwrap()
        .unwrap();
    env.record(&[("mine@a.example", None)], 1).await;
    // The other account fills its own 500 and more.
    for i in 0..MAX_RECENT + 5 {
        let address = format!("o{i}@b.example");
        let owner = owner.clone();
        let at = i64::try_from(i).unwrap() + 10;
        env.engine
            .db_for_tests()
            .call(move |s| s.record_recent(&owner, other, &[(address, None)], at))
            .await
            .unwrap();
    }
    let count = |id: AccountId| {
        let db = env.engine.db_for_tests();
        async move { db.read(move |s| s.recent_count(id)).await.unwrap() }
    };
    assert_eq!(count(other).await, i64::try_from(MAX_RECENT).unwrap());
    assert_eq!(
        count(env.account.id).await,
        1,
        "never pushed out by another"
    );
    // Pointing the account at another mail host drops its recents.
    let id = env.account.id;
    let mut moved = env.account.config.clone();
    moved.imap.host = "imap.elsewhere.example".into();
    env.engine
        .db_for_tests()
        .call({
            let owner = owner.clone();
            move |s| s.update_account_servers(&owner, id, &moved, None)
        })
        .await
        .unwrap();
    assert_eq!(count(env.account.id).await, 0);
    assert_eq!(count(other).await, i64::try_from(MAX_RECENT).unwrap());
}
