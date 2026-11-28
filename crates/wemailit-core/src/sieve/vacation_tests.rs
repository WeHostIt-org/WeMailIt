//! Vacation reply tests: the exact script for each state, reading it back,
//! escaping and injection attempts, day offsets across a DST change, the
//! checks, and reading a vacation reply made elsewhere.

use super::vacation::{
    day_offsets, folded_lines, parse_day, precheck, prepare, prepare_keeping, read_foreign,
    tokenize, Foreign, Guards, Token, MAX_LINE_BYTES, MAX_SHOWN_ADDRESSES, MAX_SHOWN_SUBJECT_CHARS,
};
use super::writer::write_script_guarded;
use super::*;

fn input() -> VacationInput {
    VacationInput {
        enabled: true,
        first_day: None,
        last_day: None,
        subject: "Away until 3 January".into(),
        message: "Hello,\r\n\r\nI am away.\r\nAda".into(),
        days: 7,
        addresses: Vec::new(),
    }
}

fn on() -> Vacation {
    prepare(&input(), Some("Europe/Berlin"), "ada@example.org", &[]).unwrap()
}

fn with_dates() -> Vacation {
    let i = VacationInput {
        first_day: Some("2026-12-21".into()),
        last_day: Some("2027-01-03".into()),
        ..input()
    };
    prepare(&i, Some("Europe/Berlin"), "ada@example.org", &[]).unwrap()
}

fn rules() -> Vec<Rule> {
    vec![Rule {
        id: "r1".into(),
        name: "Invoices".into(),
        enabled: true,
        match_kind: MatchKind::All,
        conditions: vec![Condition::From {
            op: TextOp::Contains,
            value: "billing@example.com".into(),
        }],
        actions: vec![Action::MoveTo {
            folder: "Invoices".into(),
        }],
        stop: false,
    }]
}

const GUARDS: &str = concat!(
    "    not exists \"list-id\",\r\n",
    "    not exists \"list-unsubscribe\",\r\n",
    "    not header :is \"precedence\" [\"bulk\", \"list\", \"junk\"],\r\n",
    "    anyof (not exists \"auto-submitted\", header :is \"auto-submitted\" \"no\"),\r\n",
    "    not header :contains \"x-auto-response-suppress\" [\"all\", \"oof\", \"autoreply\"],\r\n",
    "    not header :is [\"x-spam-flag\", \"x-spam\"] \"yes\",\r\n",
    "    not header :matches \"x-spam-status\" \"yes*\",\r\n",
    "    not header :contains \"content-type\" \"multipart/report\",\r\n",
    "    not address :localpart :is \"from\" [\"no-reply\", \"noreply\", \"do-not-reply\", \"donotreply\", \"mailer-daemon\", \"postmaster\"]) {\r\n",
);

/// The never-answer tests of the first format 2 scripts (`Guards::Legacy`).
const LEGACY_GUARDS: &str = concat!(
    "    not exists [\"list-id\", \"list-unsubscribe\"],\r\n",
    "    not header :is \"precedence\" [\"bulk\", \"list\", \"junk\"],\r\n",
    "    anyof (not exists \"auto-submitted\", header :is \"auto-submitted\" \"no\"),\r\n",
    "    not header :is [\"x-spam-flag\", \"x-spam\"] \"yes\",\r\n",
    "    not address :localpart :is \"from\" [\"no-reply\", \"noreply\", \"do-not-reply\", \"donotreply\", \"mailer-daemon\"]) {\r\n",
);

fn json(v: &Vacation) -> String {
    serde_json::to_string(v).unwrap()
}

#[test]
fn on_without_dates_is_written_exactly() {
    let v = on();
    let script = write_script_full(&[], Some(&v), WriteOptions::default()).unwrap();
    let expected = format!(
        concat!(
            "# WeMailIt filters, format 2. Edit these rules in WeMailIt.\r\n",
            "require [\"vacation\"]; # wemailit:require\r\n",
            "\r\n",
            "# --- BEGIN WeMailIt rules ---\r\n",
            "# wemailit:vacation {json}\r\n",
            "if allof (not exists \"list-id\",\r\n",
            "{guards}",
            "  vacation :days 7 :subject \"Away until 3 January\" :addresses [\"ada@example.org\"] text:\r\n",
            "Hello,\r\n",
            "\r\n",
            "I am away.\r\n",
            "Ada\r\n",
            ".\r\n",
            "  ;\r\n",
            "}}\r\n",
            "# --- END WeMailIt rules ---\r\n",
        ),
        json = json(&v),
        guards = GUARDS.split_once("\r\n").unwrap().1,
    );
    assert_eq!(script, expected);
    assert_eq!(v.message, "Hello,\n\nI am away.\nAda");
}

#[test]
fn dates_and_off_states_are_written() {
    let v = with_dates();
    let d = v.dates.as_ref().unwrap();
    assert_eq!(
        (d.first_offset.as_str(), d.last_offset.as_str()),
        ("+0100", "+0100")
    );
    let script = write_script_full(&rules(), Some(&v), WriteOptions::default()).unwrap();
    assert!(script.contains(
        "require [\"vacation\", \"date\", \"relational\", \"fileinto\"]; # wemailit:require\r\n"
    ));
    assert!(script.contains(&format!(
        concat!(
            "if allof (currentdate :zone \"+0100\" :value \"ge\" \"date\" \"2026-12-21\",\r\n",
            "    currentdate :zone \"+0100\" :value \"le\" \"date\" \"2027-01-03\",\r\n",
            "{}"
        ),
        GUARDS
    )));
    // First in the section, then a blank line, then the rules.
    let begin = script.find("# --- BEGIN").unwrap();
    let vac = script.find("# wemailit:vacation").unwrap();
    let rule = script.find("# wemailit:rule").unwrap();
    assert!(begin < vac && vac < rule);
    assert!(script.contains("  ;\r\n}\r\n\r\n# wemailit:rule"));

    let off = Vacation {
        enabled: false,
        ..v
    };
    let script = write_script_full(&rules(), Some(&off), WriteOptions::default()).unwrap();
    assert!(script.contains("if allof (false,\r\n    currentdate"));
    // Off keeps the text.
    assert!(script.contains("I am away.\r\n"));
}

#[test]
fn without_vacation_format_1_is_unchanged() {
    let a = write_script_full(&rules(), None, WriteOptions::default()).unwrap();
    let b = write_script(&rules()).unwrap();
    assert_eq!(a, b);
    assert!(a.starts_with("# WeMailIt filters, format 1."));
}

#[test]
fn every_state_reads_back() {
    let off_empty = prepare(
        &VacationInput {
            enabled: false,
            subject: String::new(),
            message: String::new(),
            ..input()
        },
        None,
        "ada@example.org",
        &[],
    )
    .unwrap();
    let states = [
        on(),
        with_dates(),
        Vacation {
            enabled: false,
            ..with_dates()
        },
        off_empty,
    ];
    for v in states {
        for r in [Vec::new(), rules()] {
            for options in [
                WriteOptions::default(),
                WriteOptions {
                    unicode_casemap: true,
                },
            ] {
                let script = write_script_full(&r, Some(&v), options).unwrap();
                let ours = read_ours(script.as_bytes()).expect("ours");
                assert_eq!(ours.vacation.as_ref(), Some(&v));
                assert_eq!(ours.rules, r);
                assert_eq!(
                    read_script(script.as_bytes()),
                    ScriptReading::Ours(r.clone())
                );
                let code = vacation_code(script.as_bytes()).unwrap();
                assert!(code.starts_with("# wemailit:vacation "));
                assert!(code.ends_with("  ;\n}"));
                assert_eq!(rule_code(script.as_bytes()).len(), r.len());
                // LF line endings read the same.
                let lf = script.replace("\r\n", "\n");
                assert_eq!(read_ours(lf.as_bytes()), Some(ours));
            }
        }
    }
}

#[test]
fn edited_vacation_scripts_are_made_elsewhere() {
    let script = write_script_full(&rules(), Some(&with_dates()), WriteOptions::default()).unwrap();
    let edits = [
        script.replace(":days 7", ":days 3"),
        // Only in the code, not in the comment line.
        script.replace("I am away.\r\n", "I am here.\r\n"),
        script.replace("\"2027-01-03\",\r\n", "\"2027-01-04\",\r\n"),
        script.replace("format 2.", "format 1."),
        // Two vacation lines.
        script.replacen(
            "# wemailit:vacation",
            &format!("# wemailit:vacation {}\r\n# wemailit:vacation", json(&on())),
            1,
        ),
        // A vacation line in a format 1 script.
        write_script(&rules()).unwrap().replacen(
            "# wemailit:rule",
            &format!("# wemailit:vacation {}\r\n# wemailit:rule", json(&on())),
            1,
        ),
    ];
    for edited in edits {
        assert!(
            matches!(
                read_script(edited.as_bytes()),
                ScriptReading::MadeElsewhere {
                    reason: Elsewhere::Changed,
                    ..
                }
            ),
            "{edited}"
        );
        assert_eq!(read_ours(edited.as_bytes()), None);
        assert_eq!(vacation_code(edited.as_bytes()), None);
    }
}

#[test]
fn message_lines_cannot_pose_as_code() {
    let rule_line = format!(
        "# wemailit:rule {}",
        serde_json::to_string(&rules()[0]).unwrap()
    );
    let v = prepare(
        &VacationInput {
            message: format!(
                ".\n..\n.hidden\n}}\n# --- END WeMailIt rules ---\n{rule_line}\n# wemailit:vacation {{}}\n  vacation :days 1 text:\nend"
            ),
            ..input()
        },
        None,
        "ada@example.org",
        &[],
    )
    .unwrap();
    let script = write_script_full(&[], Some(&v), WriteOptions::default()).unwrap();
    // Dot-stuffed: no message line is a lone ".".
    assert!(script.contains("text:\r\n..\r\n...\r\n..hidden\r\n}\r\n"));
    let ours = read_ours(script.as_bytes()).unwrap();
    assert_eq!(ours.rules.len(), 0);
    assert_eq!(ours.vacation.unwrap().message, v.message);
    assert_eq!(rule_code(script.as_bytes()).len(), 0);
    let code = vacation_code(script.as_bytes()).unwrap();
    assert!(code.ends_with("end\n.\n  ;\n}"));
}

#[test]
fn quotes_and_backslashes_are_escaped() {
    let v = prepare(
        &VacationInput {
            subject: "Away\" :days 1 \\\" ; discard; #".into(),
            ..input()
        },
        None,
        "ada@example.org",
        &[],
    )
    .unwrap();
    let script = write_script_full(&[], Some(&v), WriteOptions::default()).unwrap();
    assert!(script.contains(":subject \"Away\\\" :days 1 \\\\\\\" ; discard; #\" :addresses"));
    assert_eq!(read_ours(script.as_bytes()).unwrap().vacation, Some(v));
}

#[test]
fn control_characters_are_refused() {
    let bad_subjects = ["a\r\nb", "a\nb", "a\tb", "a\0b", "a\u{7f}b", "a\u{85}b"];
    for subject in bad_subjects {
        let err = prepare(
            &VacationInput {
                subject: subject.into(),
                ..input()
            },
            None,
            "a@example.org",
            &[],
        )
        .unwrap_err();
        assert_eq!(err[0].field, VacationField::Subject);
        assert_eq!(err[0].problem, VacationProblem::ControlCharacter);
    }
    for message in ["a\rb", "a\tb", "a\0b", "a\u{1b}[31mb"] {
        let err = prepare(
            &VacationInput {
                message: message.into(),
                ..input()
            },
            None,
            "a@example.org",
            &[],
        )
        .unwrap_err();
        assert_eq!(err[0].field, VacationField::Message, "{message:?}");
        assert_eq!(err[0].problem, VacationProblem::ControlCharacter);
    }
    // A stored vacation with a control character is refused by the writer.
    let mut v = on();
    v.subject = "a\r\nb".into();
    assert!(matches!(
        write_script_full(&[], Some(&v), WriteOptions::default()),
        Err(WriteError::InvalidVacation(_))
    ));
    let mut v = on();
    v.addresses = vec!["a@b\"];discard;[\"".into()];
    let script = write_script_full(&[], Some(&v), WriteOptions::default()).unwrap();
    assert!(script.contains(":addresses [\"a@b\\\"];discard;[\\\"\"]"));
    let mut v = on();
    v.addresses = vec!["a b@c".into()];
    assert!(write_script_full(&[], Some(&v), WriteOptions::default()).is_err());
}

#[test]
fn limits_are_checked() {
    let check = |i: VacationInput| prepare(&i, Some("Europe/Berlin"), "a@example.org", &[]);
    assert!(check(VacationInput {
        subject: "s".repeat(150),
        ..input()
    })
    .is_ok());
    let e = check(VacationInput {
        subject: "ü".repeat(151),
        ..input()
    })
    .unwrap_err();
    assert_eq!(
        (e[0].field, e[0].problem),
        (VacationField::Subject, VacationProblem::TooLong)
    );
    assert!(check(VacationInput {
        message: "m".repeat(4000),
        ..input()
    })
    .is_ok());
    let e = check(VacationInput {
        message: "m".repeat(4001),
        ..input()
    })
    .unwrap_err();
    assert_eq!(e[0].problem, VacationProblem::TooLong);
    // CRLF counts as one character.
    assert!(check(VacationInput {
        message: "m\r\n".repeat(2000),
        ..input()
    })
    .is_ok());
    for days in [0, 31, -1, i64::MAX] {
        let e = check(VacationInput { days, ..input() }).unwrap_err();
        assert_eq!(
            (e[0].field, e[0].problem),
            (VacationField::Days, VacationProblem::BadDays)
        );
    }
    for days in [1, 30] {
        assert_eq!(
            check(VacationInput { days, ..input() }).unwrap().days,
            u32::try_from(days).unwrap()
        );
    }
    let e = check(VacationInput {
        subject: " ".into(),
        message: "\n".into(),
        ..input()
    })
    .unwrap_err();
    assert_eq!(
        e.iter().map(|i| i.problem).collect::<Vec<_>>(),
        [VacationProblem::EmptySubject, VacationProblem::EmptyMessage]
    );
    // Off: an empty text is kept.
    assert!(check(VacationInput {
        enabled: false,
        subject: String::new(),
        message: String::new(),
        ..input()
    })
    .is_ok());
    // Off still checks the limits.
    assert!(check(VacationInput {
        enabled: false,
        message: "m".repeat(4001),
        ..input()
    })
    .is_err());
}

#[test]
fn dates_are_checked() {
    let check = |first: Option<&str>, last: Option<&str>, enabled: bool, zone: Option<&str>| {
        prepare(
            &VacationInput {
                enabled,
                first_day: first.map(Into::into),
                last_day: last.map(Into::into),
                ..input()
            },
            zone,
            "a@example.org",
            &[],
        )
    };
    let berlin = Some("Europe/Berlin");
    let e = check(Some("2026-12-21"), None, true, berlin).unwrap_err();
    assert_eq!(
        (e[0].field, e[0].problem),
        (VacationField::LastDay, VacationProblem::NoDay)
    );
    assert_eq!(
        e[0].message(),
        "Choose the last day, or untick Only Between These Dates."
    );
    let e = check(None, Some("2026-12-21"), true, berlin).unwrap_err();
    assert_eq!(e[0].field, VacationField::FirstDay);
    // Off: a single day is dropped.
    assert_eq!(
        check(Some("2026-12-21"), None, false, berlin)
            .unwrap()
            .dates,
        None
    );
    let e = check(Some("2027-01-03"), Some("2026-12-21"), true, berlin).unwrap_err();
    assert_eq!(e[0].problem, VacationProblem::LastBeforeFirst);
    // The same day is fine.
    assert!(check(Some("2026-12-21"), Some("2026-12-21"), true, berlin).is_ok());
    for bad in [
        "2026-02-30",
        "2026-1-01",
        "26-01-01",
        "2026-01-01T00",
        "",
        "0999-01-01",
        "２026-01-01",
    ] {
        let e = check(Some(bad), Some("2027-01-01"), true, berlin);
        if bad.is_empty() {
            // Blank counts as not chosen.
            assert_eq!(e.unwrap_err()[0].problem, VacationProblem::NoDay);
        } else {
            let e = e.unwrap_err();
            assert_eq!(
                (e[0].field, e[0].problem),
                (VacationField::FirstDay, VacationProblem::BadDate),
                "{bad}"
            );
        }
    }
    for zone in [
        None,
        Some("Mars/Base"),
        Some("+0100"),
        Some("../etc/passwd"),
    ] {
        let e = check(Some("2026-12-21"), Some("2027-01-03"), true, zone).unwrap_err();
        assert_eq!(
            (e[0].field, e[0].problem),
            (VacationField::TimeZone, VacationProblem::UnknownZone)
        );
    }
    // No zone is needed without dates.
    assert!(check(None, None, true, None).is_ok());
}

#[test]
fn each_day_gets_its_own_offset_across_dst() {
    let day = |s| parse_day(s).unwrap();
    // Berlin: summer time starts 2026-03-29, ends 2026-10-25.
    assert_eq!(
        day_offsets("Europe/Berlin", day("2026-03-20"), day("2026-04-05")),
        Some(("+0100".into(), "+0200".into()))
    );
    assert_eq!(
        day_offsets("Europe/Berlin", day("2026-10-20"), day("2026-11-02")),
        Some(("+0200".into(), "+0100".into()))
    );
    // The change day itself: midnight is still winter time; the end of the
    // day is summer time.
    assert_eq!(
        day_offsets("Europe/Berlin", day("2026-03-29"), day("2026-03-29")),
        Some(("+0100".into(), "+0200".into()))
    );
    // New York and half-hour zones.
    assert_eq!(
        day_offsets("America/New_York", day("2026-03-01"), day("2026-03-10")),
        Some(("-0500".into(), "-0400".into()))
    );
    assert_eq!(
        day_offsets("Asia/Kolkata", day("2026-03-01"), day("2026-03-10")),
        Some(("+0530".into(), "+0530".into()))
    );
    // Santiago skips midnight when its summer time starts (2026-09-06):
    // 00:00 -0400 becomes 01:00 -0300. The day's first instant is 04:00 UTC,
    // which is midnight at -0400: the reply must not start at 03:00 UTC
    // (23:00 the evening before), as -0300 would.
    let (first, _) = day_offsets("America/Santiago", day("2026-09-06"), day("2026-09-07")).unwrap();
    assert_eq!(first, "-0400");
    // A reply that ends on the day before stops at that same instant.
    let (_, last) = day_offsets("America/Santiago", day("2026-09-01"), day("2026-09-05")).unwrap();
    assert_eq!(last, "-0400");
    // The day after the change is an ordinary one again.
    let (first, _) = day_offsets("America/Santiago", day("2026-09-07"), day("2026-09-08")).unwrap();
    assert_eq!(first, "-0300");
    // In the script.
    let v = prepare(
        &VacationInput {
            first_day: Some("2026-03-20".into()),
            last_day: Some("2026-04-05".into()),
            ..input()
        },
        Some("Europe/Berlin"),
        "a@example.org",
        &[],
    )
    .unwrap();
    let script = write_script_full(&[], Some(&v), WriteOptions::default()).unwrap();
    assert!(script.contains("currentdate :zone \"+0100\" :value \"ge\" \"date\" \"2026-03-20\""));
    assert!(script.contains("currentdate :zone \"+0200\" :value \"le\" \"date\" \"2026-04-05\""));
}

#[test]
fn addresses_are_the_accounts_own() {
    let known = vec![
        "ada@example.org".to_owned(),
        "a.lovelace@example.org".to_owned(),
    ];
    let check = |asked: &[&str]| {
        prepare(
            &VacationInput {
                addresses: asked.iter().map(|a| (*a).to_owned()).collect(),
                ..input()
            },
            None,
            "ada@example.org",
            &known,
        )
    };
    assert_eq!(check(&[]).unwrap().addresses, ["ada@example.org"]);
    assert_eq!(
        check(&[
            "A.Lovelace@example.org",
            "a.lovelace@example.org",
            "ada@example.org"
        ])
        .unwrap()
        .addresses,
        ["ada@example.org", "a.lovelace@example.org"]
    );
    let e = check(&["boss@example.org"]).unwrap_err();
    assert_eq!(
        (e[0].field, e[0].problem),
        (VacationField::Addresses, VacationProblem::UnknownAddress)
    );
}

#[test]
fn issue_messages_never_hold_the_value() {
    let e = prepare(
        &VacationInput {
            subject: format!("secret{}", "x".repeat(200)),
            ..input()
        },
        None,
        "a@example.org",
        &[],
    )
    .unwrap_err();
    assert!(!e[0].message().contains("secret"));
    let err = WriteError::InvalidVacation(e);
    assert!(!err.to_string().contains("secret"));
}

#[test]
fn foreign_vacation_is_read_for_showing() {
    let sogo = concat!(
        "require [\"vacation\",\"date\",\"relational\"];\r\n",
        "# vacation \"commented out\";\r\n",
        "if allof ( currentdate :value \"ge\" \"date\" \"2026-07-01\", ",
        "currentdate :value \"le\" \"date\" \"2026-07-14\" ) {\r\n",
        "vacation :days 5 :addresses [\"ada@example.org\", \"al@example.org\"] ",
        ":subject \"Out \\\"of\\\" office\" text:\r\n",
        "I am away.\r\n",
        "..dotted\r\n",
        ".\r\n",
        ";\r\n",
        "}\r\n",
    );
    let Foreign::Read(found) = read_foreign(sogo.as_bytes()) else {
        panic!("not read");
    };
    assert_eq!(found.subject.as_deref(), Some("Out \"of\" office"));
    assert_eq!(found.days, Some(5));
    assert_eq!(found.addresses, ["ada@example.org", "al@example.org"]);
    assert_eq!(found.message.as_deref(), Some("I am away.\n.dotted"));
    assert_eq!(found.first_day.as_deref(), Some("2026-07-01"));
    assert_eq!(found.last_day.as_deref(), Some("2026-07-14"));

    let seconds = "require \"vacation-seconds\"; vacation :seconds 90000 \"Away\";";
    let Foreign::Read(found) = read_foreign(seconds.as_bytes()) else {
        panic!("not read");
    };
    assert_eq!(found.days, Some(2));
    assert_eq!(found.message.as_deref(), Some("Away"));

    assert_eq!(
        read_foreign(b"# vacation only in a comment\r\nkeep;"),
        Foreign::None
    );
    assert_eq!(read_foreign(b"fileinto \"vacation\";"), Foreign::None);
    assert_eq!(
        read_foreign(b"vacation :unknown 3 \"x\";"),
        Foreign::Unreadable
    );
    assert_eq!(
        read_foreign(b"vacation \"unterminated"),
        Foreign::Unreadable
    );
}

#[test]
fn a_foreign_vacation_script_stays_made_elsewhere() {
    let sogo = b"require \"vacation\";\r\nvacation :days 7 \"Away\";\r\n";
    assert!(matches!(
        read_script(sogo),
        ScriptReading::MadeElsewhere {
            reason: Elsewhere::NotWeMailIt,
            ..
        }
    ));
    assert_eq!(vacation_code(sogo), None);
}

// ---------------------------------------------------------------------------
// What the never-answer tests mean: a small evaluator of the `if` test of
// WeMailIt's vacation block, as RFC 5228 defines `allof`, `anyof`, `not`,
// `exists` (true only when every header named is there), `header` and
// `address` (true when any header matches any key), with the default
// `i;ascii-casemap` comparator. `currentdate` is not evaluated.
// ---------------------------------------------------------------------------

struct Eval<'a> {
    tokens: &'a [Token],
    at: usize,
    headers: &'a [(&'a str, &'a str)],
}

impl Eval<'_> {
    fn next(&mut self) -> Token {
        let t = self.tokens[self.at].clone();
        self.at += 1;
        t
    }

    fn strings(&mut self) -> Vec<String> {
        match self.next() {
            Token::Str(s) => vec![s],
            Token::Punct(b'[') => {
                let mut out = Vec::new();
                loop {
                    match self.next() {
                        Token::Str(s) => out.push(s),
                        Token::Punct(b',') => {}
                        Token::Punct(b']') => return out,
                        t => panic!("in a string list: {t:?}"),
                    }
                }
            }
            t => panic!("not a string list: {t:?}"),
        }
    }

    fn tests(&mut self) -> Vec<bool> {
        assert_eq!(self.next(), Token::Punct(b'('));
        let mut out = Vec::new();
        loop {
            out.push(self.test());
            match self.next() {
                Token::Punct(b',') => {}
                Token::Punct(b')') => return out,
                t => panic!("in a test list: {t:?}"),
            }
        }
    }

    fn values(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| *v)
            .collect()
    }

    fn test(&mut self) -> bool {
        let Token::Word(word) = self.next() else {
            panic!("not a test");
        };
        match word.as_str() {
            "allof" => self.tests().into_iter().all(|b| b),
            "anyof" => self.tests().into_iter().any(|b| b),
            "not" => !self.test(),
            "true" => true,
            "false" => false,
            "exists" => {
                let names = self.strings();
                names.iter().all(|n| !self.values(n).is_empty())
            }
            "header" | "address" => {
                let mut kind = "is".to_owned();
                let mut part = "all".to_owned();
                while let Token::Tag(tag) = self.tokens[self.at].clone() {
                    self.at += 1;
                    match tag.as_str() {
                        "is" | "contains" | "matches" => kind = tag,
                        "localpart" | "domain" | "all" => part = tag,
                        other => panic!("tag {other}"),
                    }
                }
                let names = self.strings();
                let keys = self.strings();
                names.iter().any(|n| {
                    self.values(n).iter().any(|v| {
                        let v = if word == "address" {
                            address_part(v, &part)
                        } else {
                            (*v).to_owned()
                        };
                        keys.iter().any(|k| compare(&kind, &v, k))
                    })
                })
            }
            other => panic!("test {other} is not evaluated here"),
        }
    }
}

fn address_part(value: &str, part: &str) -> String {
    let address = value
        .rsplit_once('<')
        .map_or(value, |(_, rest)| rest.trim_end_matches('>'))
        .trim();
    match part {
        "localpart" => address.rsplit_once('@').map_or(address, |(l, _)| l),
        "domain" => address.rsplit_once('@').map_or("", |(_, d)| d),
        _ => address,
    }
    .to_owned()
}

fn compare(kind: &str, value: &str, key: &str) -> bool {
    let (v, k) = (value.to_ascii_lowercase(), key.to_ascii_lowercase());
    match kind {
        "is" => v == k,
        "contains" => v.contains(&k),
        "matches" => glob(&v, &k),
        other => panic!("match {other}"),
    }
}

/// Sieve `:matches`: `*` any run, `?` one character.
fn glob(value: &str, pattern: &str) -> bool {
    match pattern.chars().next() {
        None => value.is_empty(),
        Some('*') => (0..=value.len())
            .filter(|i| value.is_char_boundary(*i))
            .any(|i| glob(&value[i..], &pattern[1..])),
        Some('?') => value
            .chars()
            .next()
            .is_some_and(|c| glob(&value[c.len_utf8()..], &pattern[1..])),
        Some(c) => value.starts_with(c) && glob(&value[c.len_utf8()..], &pattern[c.len_utf8()..]),
    }
}

/// Whether the vacation block of `script` answers a message with `headers`.
fn answers(script: &str, headers: &[(&str, &str)]) -> bool {
    let tokens = tokenize(script.as_bytes()).unwrap();
    let at = tokens
        .iter()
        .position(|t| *t == Token::Word("if".into()))
        .unwrap();
    let mut eval = Eval {
        tokens: &tokens,
        at: at + 1,
        headers,
    };
    eval.test()
}

const PERSONAL: [(&str, &str); 3] = [
    ("From", "Bea <bea@example.com>"),
    ("To", "ada@example.org"),
    ("Subject", "Lunch?"),
];

fn with(extra: (&'static str, &'static str)) -> Vec<(&'static str, &'static str)> {
    let mut headers: Vec<_> = PERSONAL.to_vec();
    if extra.0.eq_ignore_ascii_case("from") {
        headers.retain(|(n, _)| *n != "From");
    }
    headers.push(extra);
    headers
}

#[test]
fn one_header_alone_stops_the_reply() {
    let script = write_script_full(&[], Some(&on()), WriteOptions::default()).unwrap();
    assert!(answers(&script, &PERSONAL), "personal mail is answered");
    for stop in [
        ("List-Id", "<news.example.com>"),
        ("List-Unsubscribe", "<https://example.com/unsubscribe>"),
        ("Precedence", "bulk"),
        ("Precedence", "LIST"),
        ("Precedence", "junk"),
        ("Auto-Submitted", "auto-replied"),
        ("Auto-Submitted", "auto-generated"),
        ("X-Auto-Response-Suppress", "All"),
        ("X-Auto-Response-Suppress", "DR, OOF, AutoReply"),
        ("X-Spam-Flag", "YES"),
        ("X-Spam", "Yes"),
        ("X-Spam-Status", "Yes, score=7.1 required=5.0"),
        (
            "Content-Type",
            "multipart/report; report-type=delivery-status; boundary=\"x\"",
        ),
        (
            "From",
            "Mail Delivery System <MAILER-DAEMON@mail.example.com>",
        ),
        ("From", "postmaster@example.com"),
        ("From", "No Reply <no-reply@shop.example>"),
        ("From", "noreply@shop.example"),
        ("From", "do-not-reply@shop.example"),
        ("From", "DoNotReply@shop.example"),
    ] {
        assert!(!answers(&script, &with(stop)), "{stop:?} stops the reply");
    }
    for answered in [
        ("Auto-Submitted", "no"),
        ("X-Auto-Response-Suppress", "DR, RN, NRN"),
        ("X-Spam-Flag", "NO"),
        ("X-Spam-Status", "No, score=0.1 required=5.0"),
        ("Content-Type", "text/plain; charset=utf-8"),
        ("Content-Type", "multipart/alternative; boundary=\"x\""),
        ("Precedence", "first-class"),
        ("From", "Reply Desk <reply@example.com>"),
    ] {
        assert!(
            answers(&script, &with(answered)),
            "{answered:?} is answered"
        );
    }
    // Off: never.
    let off = Vacation {
        enabled: false,
        ..on()
    };
    let script = write_script_full(&[], Some(&off), WriteOptions::default()).unwrap();
    assert!(!answers(&script, &PERSONAL));
}

#[test]
fn the_first_format_2_scripts_still_read_as_ours_and_are_written_anew() {
    for v in [on(), with_dates()] {
        for r in [Vec::new(), rules()] {
            let legacy =
                write_script_guarded(&r, Some(&v), WriteOptions::default(), Guards::Legacy)
                    .unwrap();
            // (Without days the first test is on the `if allof (` line.)
            let rest = |guards: &'static str| guards.split_once("\r\n").unwrap().1;
            assert!(legacy.contains(rest(LEGACY_GUARDS)), "{legacy}");
            let ours = read_ours(legacy.as_bytes()).expect("still WeMailIt's");
            assert_eq!(ours.vacation.as_ref(), Some(&v));
            assert_eq!(ours.rules, r);
            assert!(vacation_code(legacy.as_bytes()).is_some());
            // The next save writes the current tests.
            let current = write_script_full(&r, Some(&v), WriteOptions::default()).unwrap();
            assert_ne!(current, legacy);
            assert!(current.contains(rest(GUARDS)));
        }
    }
    // What the old tests let through: a newsletter with only one of the two
    // list headers was answered.
    let legacy =
        write_script_guarded(&[], Some(&on()), WriteOptions::default(), Guards::Legacy).unwrap();
    assert!(answers(
        &legacy,
        &with(("List-Unsubscribe", "<mailto:leave@example.com>"))
    ));
    assert!(!answers(
        &legacy,
        &[
            ("List-Id", "<x>"),
            ("List-Unsubscribe", "<y>"),
            ("From", "a@b.example")
        ]
    ));
    // A script mixing the two shapes is not WeMailIt's.
    let mixed = legacy.replace(
        "not exists [\"list-id\", \"list-unsubscribe\"],\r\n",
        "not exists \"list-id\",\r\n    not exists \"list-unsubscribe\",\r\n",
    );
    assert_eq!(read_ours(mixed.as_bytes()), None);
}

#[test]
fn long_message_lines_are_folded_and_read_back() {
    let word = "word ";
    let long = word.repeat(400); // 2,000 bytes, spaces every 5
    let no_space = "ü".repeat(600); // 1,200 bytes, no space
    let v = prepare(
        &VacationInput {
            message: format!("{long}\n.{no_space}\nshort"),
            ..input()
        },
        None,
        "ada@example.org",
        &[],
    )
    .unwrap();
    let lines = folded_lines(&v.message);
    assert!(lines.iter().all(|l| l.len() <= MAX_LINE_BYTES), "{lines:?}");
    assert_eq!(lines.concat(), v.message.replace('\n', ""));
    // Broken after a space; without one, at a whole character.
    assert!(lines[0].ends_with(' '));
    assert_eq!(lines[0].len(), 995);
    assert!(lines.iter().any(|l| l.starts_with(".ü")));
    let script = write_script_full(&[], Some(&v), WriteOptions::default()).unwrap();
    // A folded part that starts with a dot is dot-stuffed too.
    assert!(script.contains("\r\n..ü"));
    let ours = read_ours(script.as_bytes()).unwrap();
    assert_eq!(ours.vacation.unwrap().message, v.message);
    // A line of exactly the limit is not folded.
    let exact = "x".repeat(MAX_LINE_BYTES);
    assert_eq!(folded_lines(&exact), [exact.as_str()]);
}

#[test]
fn off_does_not_check_the_days() {
    let check = |first: &str, last: &str, zone: Option<&str>| {
        prepare(
            &VacationInput {
                enabled: false,
                first_day: Some(first.into()),
                last_day: Some(last.into()),
                ..input()
            },
            zone,
            "a@example.org",
            &[],
        )
    };
    // In the wrong order: kept, never sent.
    let v = check("2027-01-03", "2026-12-21", Some("Europe/Berlin")).unwrap();
    assert_eq!(v.dates.as_ref().unwrap().first, "2027-01-03");
    let script = write_script_full(&[], Some(&v), WriteOptions::default()).unwrap();
    assert_eq!(read_ours(script.as_bytes()).unwrap().vacation, Some(v));
    // Not days of the calendar, or no usable zone: dropped.
    assert_eq!(
        check("2026-02-30", "x", Some("Europe/Berlin"))
            .unwrap()
            .dates,
        None
    );
    assert_eq!(
        check("2026-12-21", "2027-01-03", Some("Mars/Olympus"))
            .unwrap()
            .dates,
        None
    );
    assert_eq!(check("2026-12-21", "2027-01-03", None).unwrap().dates, None);
    // On: every problem of the days at once.
    let e = prepare(
        &VacationInput {
            first_day: Some("2026-02-30".into()),
            last_day: Some("0999-01-01".into()),
            ..input()
        },
        Some("Mars/Olympus"),
        "a@example.org",
        &[],
    )
    .unwrap_err();
    assert_eq!(
        e.iter().map(|i| (i.field, i.problem)).collect::<Vec<_>>(),
        [
            (VacationField::FirstDay, VacationProblem::BadDate),
            (VacationField::LastDay, VacationProblem::BadDate),
            (VacationField::TimeZone, VacationProblem::UnknownZone),
        ]
    );
}

#[test]
fn the_stored_zone_is_kept_without_one_in_the_request() {
    let dated = VacationInput {
        first_day: Some("2026-12-21".into()),
        last_day: Some("2027-01-03".into()),
        ..input()
    };
    let stored = with_dates().dates.unwrap();
    assert_eq!(stored.zone, "Europe/Berlin");
    // No zone named: the stored one.
    let v = prepare_keeping(&dated, None, "ada@example.org", &[], Some(&stored)).unwrap();
    assert_eq!(v.dates.as_ref().unwrap().zone, "Europe/Berlin");
    // A zone named replaces it.
    let v = prepare_keeping(
        &dated,
        Some("America/New_York"),
        "ada@example.org",
        &[],
        Some(&stored),
    )
    .unwrap();
    let d = v.dates.unwrap();
    assert_eq!(
        (d.zone.as_str(), d.first_offset.as_str()),
        ("America/New_York", "-0500")
    );
    // None stored and none named: refused while on.
    let e = prepare_keeping(&dated, None, "ada@example.org", &[], None).unwrap_err();
    assert_eq!(e[0].problem, VacationProblem::UnknownZone);
    // Before connecting, a missing zone is not yet a problem.
    assert!(precheck(&dated, None, "ada@example.org", &[]).is_ok());
}

#[test]
fn a_zone_this_machine_does_not_know_stays_ours() {
    // Saved by a WeMailIt whose time zone database knows a zone this one
    // does not.
    let mut v = with_dates();
    let d = v.dates.as_mut().unwrap();
    d.zone = "Mars/Olympus_Mons".into();
    d.first_offset = "+0230".into();
    d.last_offset = "+0230".into();
    let script = write_script_full(&rules(), Some(&v), WriteOptions::default()).unwrap();
    let ours = read_ours(script.as_bytes()).expect("still WeMailIt's");
    assert_eq!(ours.vacation.as_ref(), Some(&v));
    assert!(matches!(
        read_script(script.as_bytes()),
        ScriptReading::Ours(_)
    ));
    let stored = v.dates.clone().unwrap();
    // Saved again with the same days (switched off, say): the stored offsets
    // are kept.
    let same = VacationInput {
        enabled: false,
        first_day: Some(stored.first.clone()),
        last_day: Some(stored.last.clone()),
        ..input()
    };
    let again = prepare_keeping(&same, None, "ada@example.org", &[], Some(&stored)).unwrap();
    assert_eq!(again.dates.as_ref(), Some(&stored));
    let on_again = VacationInput {
        enabled: true,
        ..same.clone()
    };
    let again = prepare_keeping(&on_again, None, "ada@example.org", &[], Some(&stored)).unwrap();
    assert_eq!(again.dates.as_ref(), Some(&stored));
    // Other days need a zone this machine knows.
    let moved = VacationInput {
        last_day: Some("2027-01-10".into()),
        ..on_again
    };
    let e = prepare_keeping(&moved, None, "ada@example.org", &[], Some(&stored)).unwrap_err();
    assert_eq!(e[0].problem, VacationProblem::UnknownZone);
    // A name of the wrong shape is never stored.
    let mut bad = with_dates();
    bad.dates.as_mut().unwrap().zone = "../etc/passwd".into();
    assert!(write_script_full(&[], Some(&bad), WriteOptions::default()).is_err());
}

#[test]
fn what_is_read_of_a_reply_made_elsewhere_is_capped() {
    let many: Vec<String> = (0..200).map(|i| format!("\"a{i}@example.org\"")).collect();
    let script = format!(
        "require \"vacation\";\r\nvacation :subject \"{}\" :addresses [{}] :days 3 \"Away\";\r\n",
        "s".repeat(5000),
        many.join(", ")
    );
    let Foreign::Read(found) = read_foreign(script.as_bytes()) else {
        panic!("not read");
    };
    assert_eq!(
        found.subject.unwrap().chars().count(),
        MAX_SHOWN_SUBJECT_CHARS
    );
    assert_eq!(found.addresses.len(), MAX_SHOWN_ADDRESSES);
    // A script over the largest shown is not read, only looked for the word.
    let huge = format!("vacation \"x\";\r\n# {}\r\n", "y".repeat(MAX_SCRIPT_BYTES));
    assert_eq!(read_foreign(huge.as_bytes()), Foreign::Unreadable);
    let huge = format!("keep;\r\n# {}\r\n", "y".repeat(MAX_SCRIPT_BYTES));
    assert_eq!(read_foreign(huge.as_bytes()), Foreign::None);
}
