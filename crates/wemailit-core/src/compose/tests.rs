//! Composition tests: golden output, and messages parsed back with `mail-parser`.

use mail_parser::{AddressList, HeaderName, MessageParser};

use super::*;

fn addr(name: Option<&str>, address: &str) -> EmailAddress {
    EmailAddress {
        name: name.map(str::to_owned),
        address: address.to_owned(),
    }
}

fn identity() -> EmailAddress {
    addr(Some("Ada Lovelace"), "ada@example.org")
}

fn env() -> ComposeEnv {
    ComposeEnv {
        date: 1_717_408_800,
        unique: "0123456789abcdef0123456789abcdef".into(),
    }
}

fn draft() -> Draft {
    Draft {
        to: vec![addr(Some("Bob"), "bob@example.org")],
        subject: "Plan".into(),
        text: "Hello Bob,\nsee you.\n".into(),
        ..Draft::default()
    }
}

fn build(d: &Draft) -> Composed {
    compose(d, &identity(), &Threading::default(), &env()).unwrap()
}

fn build_err(d: &Draft) -> Error {
    compose(d, &identity(), &Threading::default(), &env()).unwrap_err()
}

fn text(raw: &[u8]) -> &str {
    std::str::from_utf8(raw).unwrap()
}

fn addresses(a: Option<AddressList<'_>>) -> Vec<String> {
    a.map_or_default(|a| {
        a.mailboxes()
            .filter_map(|x| x.address().map(str::to_owned))
            .collect()
    })
}

#[test]
fn golden_plain_text_message() {
    let c = build(&draft());
    assert_eq!(
        text(&c.raw),
        "Date: Mon, 03 Jun 2024 10:00:00 +0000\r\n\
         From: Ada Lovelace <ada@example.org>\r\n\
         To: Bob <bob@example.org>\r\n\
         Subject: Plan\r\n\
         Message-ID: <0123456789abcdef0123456789abcdef@example.org>\r\n\
         MIME-Version: 1.0\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\
         Content-Transfer-Encoding: 7bit\r\n\
         \r\n\
         Hello Bob,\r\n\
         see you.\r\n"
    );
    assert_eq!(c.message_id, "0123456789abcdef0123456789abcdef@example.org");
    assert_eq!(c.envelope_from, "ada@example.org");
    assert_eq!(c.recipients, ["bob@example.org"]);
    assert_eq!(c.sent_copy, c.raw);
    assert!(!c.smtputf8);
}

#[test]
fn non_ascii_headers_and_body_round_trip() {
    let d = Draft {
        to: vec![addr(Some("Jürgen Groß"), "juergen@example.org")],
        cc: vec![addr(Some("O'Brien, Pat \"PJ\""), "pat@example.org")],
        subject: format!("Grüße aus Köln – {}", "sehr lange Betreffzeile ".repeat(5)),
        text: "Schöne Grüße\n\n– Ada".into(),
        ..draft()
    };
    let c = build(&d);
    assert!(c.raw.is_ascii(), "headers and body are 7-bit");
    assert!(!c.smtputf8);
    let raw = text(&c.raw);
    assert!(raw.contains("Content-Transfer-Encoding: quoted-printable"));
    let (head, _) = raw.split_once("\r\n\r\n").unwrap();
    assert!(head.split("\r\n").all(|l| l.len() <= 78), "{head}");

    let m = MessageParser::new().parse(&c.raw).unwrap();
    assert_eq!(m.subject(), Some(d.subject.trim()));
    let to = m.to().unwrap().first().unwrap();
    assert_eq!(to.name(), Some("Jürgen Groß"));
    assert_eq!(to.address(), Some("juergen@example.org"));
    let cc = m.cc().unwrap().first().unwrap();
    assert_eq!(cc.name(), Some("O'Brien, Pat \"PJ\""));
    assert_eq!(
        m.body_text(0).unwrap().replace("\r\n", "\n").trim_end(),
        "Schöne Grüße\n\n– Ada"
    );
    assert_eq!(m.date().unwrap().to_timestamp(), 1_717_408_800);
    assert_eq!(
        m.message_id(),
        Some("0123456789abcdef0123456789abcdef@example.org")
    );
}

#[test]
fn a_sent_message_has_no_signature_marker_but_a_saved_draft_keeps_it() {
    let d = Draft {
        html: Some(
            "<p>Hi</p><div data-wemailit-signature=\"Private Work Name\">\
             <div><b>Ada</b></div></div>"
                .into(),
        ),
        ..draft()
    };
    let sent = build(&d);
    for raw in [&sent.raw, &sent.sent_copy] {
        let m = MessageParser::new().parse(raw).unwrap();
        let html = m.body_html(0).unwrap();
        assert!(!html.contains("wemailit-signature"), "{html}");
        assert!(!html.contains("Private Work Name"), "{html}");
        assert!(html.contains("<div><div><b>Ada</b></div></div>"), "{html}");
    }
    let headers = DraftHeaders {
        draft_id: "0123456789abcdef0123456789abcdef".into(),
        revision: 1,
        forwarded: None,
        send_at: None,
    };
    let saved = compose_draft(&d, &identity(), &Threading::default(), &env(), &headers).unwrap();
    let m = MessageParser::new().parse(&saved.sent_copy).unwrap();
    assert!(m
        .body_html(0)
        .unwrap()
        .contains("<div data-wemailit-signature=\"Private Work Name\">"));
}

#[test]
fn the_signature_marker_is_removed_however_it_is_written() {
    use crate::signatures::without_signature_marker as strip;
    let cases = [
        ("<div data-wemailit-signature=\"A\">x</div>", "<div>x</div>"),
        ("<div data-wemailit-signature>x</div>", "<div>x</div>"),
        ("<div data-wemailit-signature=''>x</div>", "<div>x</div>"),
        ("<div data-wemailit-signature=A>x</div>", "<div>x</div>"),
        (
            "<div class=\"s\" DATA-WEMAILIT-SIGNATURE = \"A > B\" id=x>y</div>",
            "<div class=\"s\" id=x>y</div>",
        ),
        (
            "<div title=\"data-wemailit-signature=1\">y</div>",
            "<div title=\"data-wemailit-signature=1\">y</div>",
        ),
        (
            "<p>the words data-wemailit-signature in text</p>",
            "<p>the words data-wemailit-signature in text</p>",
        ),
        (
            "<div data-wemailit-signature-x=\"1\">y</div>",
            "<div data-wemailit-signature-x=\"1\">y</div>",
        ),
        ("<p>Grüße</p>", "<p>Grüße</p>"),
    ];
    for (input, expected) in cases {
        assert_eq!(strip(input), expected, "{input}");
    }
}

#[test]
fn mostly_non_ascii_text_uses_base64() {
    let d = Draft {
        text: "こんにちは世界。".repeat(20),
        ..draft()
    };
    let c = build(&d);
    assert!(text(&c.raw).contains("Content-Transfer-Encoding: base64"));
    let m = MessageParser::new().parse(&c.raw).unwrap();
    assert_eq!(m.body_text(0).unwrap().trim_end(), d.text);
}

#[test]
fn html_and_attachments_build_mixed_alternative() {
    let pdf = b"%PDF-1.4\n\x00\x01\xff binary".to_vec();
    let d = Draft {
        html: Some("<p>Hello <b>Bob</b></p>".into()),
        attachments: vec![
            OutgoingAttachment {
                filename: "report.pdf".into(),
                content_type: "application/PDF".into(),
                data: pdf.clone(),
            },
            OutgoingAttachment {
                filename: format!("Übersicht {}.txt", "sehr lang ".repeat(8)),
                content_type: "text/plain".into(),
                data: "Zeile\n".repeat(100).into_bytes(),
            },
            OutgoingAttachment {
                filename: "../../etc/passwd".into(),
                content_type: "application/octet-stream".into(),
                data: vec![1, 2, 3],
            },
        ],
        ..draft()
    };
    let c = build(&d);
    let raw = text(&c.raw);
    assert!(raw.contains("Content-Type: multipart/mixed;"));
    assert!(raw.contains("Content-Type: multipart/alternative;"));
    assert!(c.raw.is_ascii());
    assert!(raw.split("\r\n").all(|l| l.len() <= 78), "{raw}");

    let m = MessageParser::new().parse(&c.raw).unwrap();
    assert_eq!(m.body_text(0).unwrap().trim_end(), "Hello Bob,\r\nsee you.");
    assert_eq!(
        m.body_html(0).unwrap().trim_end(),
        "<p>Hello <b>Bob</b></p>"
    );
    let atts: Vec<_> = m.attachments().collect();
    assert_eq!(atts.len(), 3);
    assert_eq!(atts[0].attachment_name(), Some("report.pdf"));
    assert_eq!(atts[0].decoded().as_ref(), pdf.as_slice());
    let ct = atts[0].content_type().unwrap();
    assert_eq!((ct.ctype(), ct.subtype()), ("application", Some("pdf")));
    assert_eq!(
        atts[1].attachment_name(),
        Some(d.attachments[1].filename.as_str())
    );
    assert_eq!(atts[1].decoded().as_ref(), d.attachments[1].data.as_slice());
    assert_eq!(atts[2].attachment_name(), Some(".._.._etc_passwd"));

    // The engine's own parser agrees.
    let parsed = crate::mime::parse_message(MessageId(1), &c.raw).unwrap();
    assert!(parsed.has_attachments);
    assert_eq!(parsed.body.attachments.len(), 3);
}

#[test]
fn bcc_is_only_in_the_envelope_and_the_sent_copy() {
    let d = Draft {
        cc: vec![
            addr(None, "carol@example.org"),
            addr(None, "BOB@example.org"),
        ],
        bcc: vec![addr(Some("Secret Sam"), "sam@example.org")],
        ..draft()
    };
    let c = build(&d);
    assert_eq!(
        c.recipients,
        ["bob@example.org", "carol@example.org", "sam@example.org"],
        "deduplicated, Bcc included"
    );
    let raw = text(&c.raw);
    assert!(!raw.to_ascii_lowercase().contains("bcc"), "{raw}");
    assert!(!raw.contains("sam@example.org"));
    let m = MessageParser::new().parse(&c.raw).unwrap();
    assert!(m.bcc().is_none());

    let copy = MessageParser::new().parse(&c.sent_copy).unwrap();
    assert_eq!(addresses(copy.bcc()), ["sam@example.org"]);
    assert_eq!(copy.message_id(), m.message_id());
}

#[test]
fn reply_and_forward_threading_headers() {
    let refs: Vec<String> = (0..30).map(|i| format!("r{i}@example.org")).collect();
    let threading = Threading::reply(Some("parent@example.org"), &refs);
    let c = compose(&draft(), &identity(), &threading, &env()).unwrap();
    let m = MessageParser::new().parse(&c.raw).unwrap();
    assert_eq!(
        m.in_reply_to().and_then(|l| l.first()),
        Some("parent@example.org"),
        "{}",
        text(&c.raw)
    );
    let references: Vec<String> = m
        .references()
        .unwrap()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(references.len(), MAX_REFERENCES);
    assert_eq!(references[0], "r0@example.org");
    assert_eq!(references.last().unwrap(), "parent@example.org");

    let c = compose(
        &draft(),
        &identity(),
        &Threading::forward(Some("orig@example.org")),
        &env(),
    )
    .unwrap();
    let raw = text(&c.raw);
    assert!(!raw.contains("In-Reply-To"));
    assert!(raw.contains("References: <orig@example.org>\r\n"));

    // Ids that could break the header are dropped, not sent.
    let bad = Threading::reply(Some("x>\r\nBcc: evil@example.org"), &[]);
    let c = compose(&draft(), &identity(), &bad, &env()).unwrap();
    assert!(!text(&c.raw).contains("evil"));
}

#[test]
fn header_injection_is_rejected() {
    let cases: Vec<(&str, Draft)> = vec![
        (
            "subject",
            Draft {
                subject: "Hi\r\nBcc: evil@example.org".into(),
                ..draft()
            },
        ),
        (
            "subject",
            Draft {
                subject: "Hi\nX-Evil: 1".into(),
                ..draft()
            },
        ),
        (
            "to",
            Draft {
                to: vec![addr(None, "bob@example.org\r\nBcc: evil@example.org")],
                ..draft()
            },
        ),
        (
            "to",
            Draft {
                to: vec![addr(
                    Some("Bob\r\nBcc: evil@example.org"),
                    "bob@example.org",
                )],
                ..draft()
            },
        ),
        (
            "cc",
            Draft {
                cc: vec![addr(None, "a@example.org>, <evil@example.org")],
                ..draft()
            },
        ),
        (
            "bcc",
            Draft {
                bcc: vec![addr(None, "evil@example.org\n")],
                ..draft()
            },
        ),
        (
            "from",
            Draft {
                from: Some(addr(Some("Ada\rX"), "ada@example.org")),
                ..draft()
            },
        ),
        (
            "reply_to",
            Draft {
                reply_to: vec![addr(None, "x@example.org\0")],
                ..draft()
            },
        ),
        (
            "attachments.filename",
            Draft {
                attachments: vec![OutgoingAttachment {
                    filename: "a.pdf\r\nContent-Type: text/html".into(),
                    content_type: "application/pdf".into(),
                    data: vec![],
                }],
                ..draft()
            },
        ),
        (
            "attachments.content_type",
            Draft {
                attachments: vec![OutgoingAttachment {
                    filename: "a.pdf".into(),
                    content_type: "application/pdf\r\nX-Evil: 1".into(),
                    data: vec![],
                }],
                ..draft()
            },
        ),
        (
            "attachments.content_type",
            Draft {
                attachments: vec![OutgoingAttachment {
                    filename: "a.pdf".into(),
                    content_type: "text/html; charset=\"x\"".into(),
                    data: vec![],
                }],
                ..draft()
            },
        ),
    ];
    for (field, d) in cases {
        match build_err(&d) {
            Error::InvalidDraft { field: f, .. } => assert_eq!(f, field, "{d:?}"),
            other => panic!("unexpected {other:?} for {d:?}"),
        }
    }
}

#[test]
fn needs_a_recipient() {
    let d = Draft {
        to: vec![],
        ..draft()
    };
    assert!(matches!(
        build_err(&d),
        Error::InvalidDraft { field: "to", .. }
    ));
    // Bcc only is fine; there is then no To header.
    let d = Draft {
        to: vec![],
        bcc: vec![addr(None, "sam@example.org")],
        ..draft()
    };
    let c = build(&d);
    assert!(!text(&c.raw).contains("\r\nTo:"));
    assert_eq!(c.recipients, ["sam@example.org"]);
}

#[test]
fn non_ascii_addresses_need_smtputf8() {
    let d = Draft {
        to: vec![addr(Some("Jürgen"), "jürgen@bücher.example")],
        ..draft()
    };
    let c = build(&d);
    assert!(c.smtputf8);
    let m = MessageParser::new().parse(&c.raw).unwrap();
    assert_eq!(addresses(m.to()), ["jürgen@bücher.example"]);
    // A non-ASCII Bcc address only appears in the envelope, but still needs it.
    let d = Draft {
        bcc: vec![addr(None, "jürgen@bücher.example")],
        ..draft()
    };
    let c = build(&d);
    assert!(c.raw.is_ascii());
    assert!(c.smtputf8);
}

#[test]
fn message_id_uses_the_sender_domain_and_boundaries_are_unique() {
    let d = Draft {
        from: Some(addr(None, "alias@Example.NET")),
        html: Some("<p>x</p>".into()),
        attachments: vec![OutgoingAttachment {
            filename: "a.bin".into(),
            content_type: "application/octet-stream".into(),
            data: vec![0; 10],
        }],
        ..draft()
    };
    let c = build(&d);
    assert_eq!(c.message_id, "0123456789abcdef0123456789abcdef@example.net");
    assert_eq!(c.envelope_from, "alias@Example.NET");
    let raw = text(&c.raw);
    assert!(raw.contains("boundary=\"=_wemailit_0123456789abcdef0123456789abcdef_1\""));
    assert!(raw.contains("boundary=\"=_wemailit_0123456789abcdef0123456789abcdef_2\""));
    let m = MessageParser::new().parse(&c.raw).unwrap();
    assert!(m.headers().contains(HeaderName::MimeVersion));
    let env = ComposeEnv::now().unwrap();
    assert_eq!(env.unique.len(), 32);
    assert_ne!(env.unique, ComposeEnv::now().unwrap().unique);
}

#[test]
fn text_containing_the_boundary_prefix_is_encoded() {
    let d = Draft {
        text: "--=_wemailit_0123456789abcdef0123456789abcdef_1--".into(),
        attachments: vec![OutgoingAttachment {
            filename: "a.txt".into(),
            content_type: "text/plain".into(),
            data: b"x".to_vec(),
        }],
        ..draft()
    };
    let c = build(&d);
    let m = MessageParser::new().parse(&c.raw).unwrap();
    assert_eq!(m.body_text(0).unwrap().trim_end(), d.text);
    assert_eq!(m.attachments().count(), 1);
}

#[test]
fn an_answer_to_an_invitation_carries_its_calendar_part() {
    let part = CalendarPart {
        method: "REPLY",
        text: "BEGIN:VCALENDAR\r\nMETHOD:REPLY\r\nEND:VCALENDAR\r\n".to_owned(),
    };
    let c = compose_with(
        &draft(),
        &identity(),
        &Threading::default(),
        &env(),
        Some(&part),
    )
    .unwrap();
    let raw = text(&c.raw);
    assert!(raw.contains("multipart/alternative"));
    assert!(raw.contains("text/calendar; charset=utf-8; method=REPLY"));
    assert!(raw.contains("METHOD:REPLY"));
    // Without one, the message is as before.
    let plain = build(&draft());
    assert!(!text(&plain.raw).contains("text/calendar"));
}
