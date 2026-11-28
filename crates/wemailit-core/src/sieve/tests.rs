//! Writer and reader tests: the exact output for the mockup's rules,
//! validation, injection attempts, scripts made elsewhere, and generated
//! round trips checked with a small Sieve lexer.

use super::writer::{quoted, wildcard_literal};
use super::*;

fn rule(id: &str, conditions: Vec<Condition>, actions: Vec<Action>) -> Rule {
    Rule {
        id: id.into(),
        name: format!("Rule {id}"),
        enabled: true,
        match_kind: MatchKind::All,
        conditions,
        actions,
        stop: false,
    }
}

fn from(op: TextOp, value: &str) -> Condition {
    Condition::From {
        op,
        value: value.into(),
    }
}

fn move_to(folder: &str) -> Action {
    Action::MoveTo {
        folder: folder.into(),
    }
}

/// The mockup's first rules (view 1).
fn mockup_rules() -> Vec<Rule> {
    vec![
        Rule {
            name: "Invoices".into(),
            ..rule(
                "r1",
                vec![from(TextOp::Contains, "billing@example.com")],
                vec![move_to("Invoices"), Action::MarkRead],
            )
        },
        Rule {
            name: "Newsletters".into(),
            match_kind: MatchKind::Any,
            stop: true,
            ..rule(
                "r2",
                vec![
                    Condition::Header {
                        header: "List-Id".into(),
                        op: TextOp::Contains,
                        value: "news.example.net".into(),
                    },
                    from(TextOp::EndsWith, "@news.example.net"),
                ],
                vec![move_to("Newsletters")],
            )
        },
        Rule {
            name: "Copy To Home Account".into(),
            ..rule(
                "r4",
                vec![Condition::ToOrCc {
                    op: TextOp::Contains,
                    value: "family@example.com".into(),
                }],
                vec![Action::ForwardTo {
                    address: "dana.family@example.net".into(),
                }],
            )
        },
        Rule {
            name: "Large Files".into(),
            enabled: false,
            ..rule(
                "r6",
                vec![
                    Condition::Size {
                        op: SizeOp::LargerThan,
                        amount: 10,
                        unit: SizeUnit::Mb,
                    },
                    Condition::HasAttachment,
                ],
                vec![Action::Flag],
            )
        },
    ]
}

// --------------------------------------------------------------------- writer

/// The format-stability rule: within format 1, the script written for rules
/// that were valid before never changes (scripts on servers would stop
/// reading as WeMailIt's). Changing this expected text means a new
/// `FORMAT_VERSION` and keeping a reader for format 1.
#[test]
fn format_1_output_for_existing_rules_never_changes() {
    let script = write_script(&mockup_rules()).unwrap();
    let expected = [
        "# WeMailIt filters, format 1. Edit these rules in WeMailIt.",
        r#"require ["fileinto", "copy", "imap4flags", "mime"]; # wemailit:require"#,
        "",
        "# --- BEGIN WeMailIt rules ---",
        r#"# wemailit:rule {"id":"r1","name":"Invoices","enabled":true,"match":"all","conditions":[{"field":"from","op":"contains","value":"billing@example.com"}],"actions":[{"action":"move_to","folder":"Invoices"},{"action":"mark_read"}],"stop":false}"#,
        r#"if address :all :contains "from" "billing@example.com" {"#,
        r#"  addflag "\\Seen";"#,
        r#"  fileinto "Invoices";"#,
        "}",
        "",
        r#"# wemailit:rule {"id":"r2","name":"Newsletters","enabled":true,"match":"any","conditions":[{"field":"header","header":"List-Id","op":"contains","value":"news.example.net"},{"field":"from","op":"ends_with","value":"@news.example.net"}],"actions":[{"action":"move_to","folder":"Newsletters"}],"stop":true}"#,
        r#"if anyof (header :contains "List-Id" "news.example.net","#,
        r#"    address :all :matches "from" "*@news.example.net") {"#,
        r#"  fileinto "Newsletters";"#,
        "  stop;",
        "}",
        "",
        r#"# wemailit:rule {"id":"r4","name":"Copy To Home Account","enabled":true,"match":"all","conditions":[{"field":"to_or_cc","op":"contains","value":"family@example.com"}],"actions":[{"action":"forward_to","address":"dana.family@example.net"}],"stop":false}"#,
        r#"if address :all :contains ["to", "cc"] "family@example.com" {"#,
        r#"  redirect :copy "dana.family@example.net";"#,
        "}",
        "",
        r#"# wemailit:rule {"id":"r6","name":"Large Files","enabled":false,"match":"all","conditions":[{"field":"size","op":"larger_than","amount":10,"unit":"mb"},{"field":"has_attachment"}],"actions":[{"action":"flag"}],"stop":false}"#,
        r"if allof (false, allof (size :over 10M,",
        r#"    anyof (header :mime :anychild :param "filename" :matches "Content-Disposition" "*", header :mime :anychild :param "name" :matches "Content-Type" "*"))) {"#,
        r#"  addflag "\\Flagged";"#,
        "}",
        "# --- END WeMailIt rules ---",
        "",
    ]
    .join("\r\n");
    assert_eq!(script, expected);
}

#[test]
fn actions_are_written_flags_first_and_move_last() {
    let r = rule(
        "a",
        vec![from(TextOp::Is, "x@example.com")],
        vec![
            Action::MoveToTrash {
                folder: "Papierkorb".into(),
            },
            Action::Flag,
            Action::CopyTo {
                folder: "Backup".into(),
            },
            Action::MarkRead,
        ],
    );
    let script = write_script(&[r]).unwrap();
    assert!(
        script.contains(
            "  addflag [\"\\\\Flagged\", \"\\\\Seen\"];\r\n  fileinto :copy \"Backup\";\r\n  fileinto \"Papierkorb\";\r\n}"
        ),
        "{script}"
    );
    assert!(script.contains(r#"require ["fileinto", "copy", "imap4flags"];"#));
    // Never `discard`, `keep` or `reject`.
    for word in ["discard", "reject", "keep;"] {
        assert!(!script.contains(word), "{script}");
    }
}

#[test]
fn no_rules_is_a_valid_empty_script() {
    let script = write_script(&[]).unwrap();
    assert_eq!(
        script,
        "# WeMailIt filters, format 1. Edit these rules in WeMailIt.\r\n\r\n\
         # --- BEGIN WeMailIt rules ---\r\n# --- END WeMailIt rules ---\r\n"
    );
    assert_eq!(
        read_script(script.as_bytes()),
        ScriptReading::Ours(Vec::new())
    );
}

#[test]
fn begins_and_ends_with_take_wildcards_literally() {
    assert_eq!(wildcard_literal(r"50% *off? \o/"), r"50% \*off\? \\o/");
    let r = rule(
        "w",
        vec![
            Condition::Subject {
                op: TextOp::BeginsWith,
                value: r"[CI] *nightly? \".into(),
            },
            Condition::Subject {
                op: TextOp::MatchesPattern,
                value: "Build * passed".into(),
            },
        ],
        vec![Action::MarkRead],
    );
    let script = write_script(&[r]).unwrap();
    // Wildcard escapes, then string escapes: `\*` becomes `\\*` in the quotes.
    assert!(
        script.contains(r#"header :matches "subject" "[CI] \\*nightly\\? \\\\*""#),
        "{script}"
    );
    assert!(script.contains(r#"header :matches "subject" "Build * passed""#));
}

#[test]
fn size_is_written_with_its_unit() {
    let r = rule(
        "s",
        vec![Condition::Size {
            op: SizeOp::SmallerThan,
            amount: 512,
            unit: SizeUnit::Kb,
        }],
        vec![Action::Flag],
    );
    assert!(write_script(&[r])
        .unwrap()
        .contains("if size :under 512K {"));
}

// ----------------------------------------------------------------- validation

fn problems(rules: &[Rule]) -> Vec<(usize, RuleField, Problem)> {
    validate_rules(rules)
        .unwrap_err()
        .into_iter()
        .map(|p| (p.rule, p.field, p.problem))
        .collect()
}

#[test]
#[allow(clippy::too_many_lines)] // one block per mockup check
fn validation_follows_the_mockup() {
    let ok = || rule("ok", vec![from(TextOp::Is, "a@b.c")], vec![Action::Flag]);
    assert!(validate_rules(&[ok()]).is_ok());

    let mut r = ok();
    r.conditions.clear();
    r.actions.clear();
    r.name = "   ".into();
    assert_eq!(
        problems(&[r]),
        vec![
            (0, RuleField::Name, Problem::EmptyName),
            (0, RuleField::Conditions, Problem::NoConditions),
            (0, RuleField::Actions, Problem::NoActions),
        ]
    );

    let mut r = ok();
    r.actions = vec![
        move_to("A"),
        move_to("B"),
        Action::MoveToTrash {
            folder: "Trash".into(),
        },
    ];
    assert_eq!(
        problems(&[r]),
        vec![
            (0, RuleField::Action(0), Problem::TwoMoves),
            (0, RuleField::Action(1), Problem::TwoMoves),
        ]
    );
    let mut r = ok();
    r.actions = vec![
        move_to("A"),
        Action::MoveToTrash {
            folder: "Trash".into(),
        },
    ];
    assert_eq!(
        problems(&[r]),
        vec![(0, RuleField::Action(0), Problem::MoveAndTrash)]
    );

    let fwd = |a: &str| Action::ForwardTo { address: a.into() };
    let mut r = ok();
    r.actions = vec![fwd("a@b.example"), fwd("c@d.example")];
    assert_eq!(problems(&[r]).len(), 2);
    for bad in [
        "plain",
        "a@b",
        "two@a.b, three@c.d",
        "Name <a@b.c>",
        "a@b.c\r\nBcc: x@y.z",
        "a b@c.d",
        "@b.c",
        "a@.c",
        "a@b.",
        "a\"@b.c",
        // Invisible and bidi characters, malformed dot-atoms and hosts.
        "a\u{200b}b@x.y",
        "a@x\u{200b}.y",
        "\u{202e}moc.live@a",
        "a@b.c\u{202e}",
        "a..b@x.y",
        ".a@x.y",
        "a.@x.y",
        "a@b..c",
        "a@-b.c",
        "a@b-.c",
        "a@b_c.d",
        "ü@x.y",
        "a@bücher.de",
    ] {
        let mut r = ok();
        r.actions = vec![fwd(bad)];
        assert!(validate_rules(&[r]).is_err(), "{bad:?}");
    }

    let header = |h: &str| Condition::Header {
        header: h.into(),
        op: TextOp::Is,
        value: "x".into(),
    };
    for bad in ["", "List Id", "List-Id:", "Fröm", "a\tb"] {
        let mut r = ok();
        r.conditions = vec![header(bad)];
        assert_eq!(
            problems(&[r]),
            vec![(0, RuleField::Condition(0), Problem::BadHeaderName)],
            "{bad:?}"
        );
    }
    for amount in [0, 1_000_000] {
        let mut r = ok();
        r.conditions = vec![Condition::Size {
            op: SizeOp::LargerThan,
            amount,
            unit: SizeUnit::Mb,
        }];
        assert_eq!(
            problems(&[r]),
            vec![(0, RuleField::Condition(0), Problem::BadSize)]
        );
    }
    let mut r = ok();
    r.conditions = vec![from(TextOp::Contains, " ")];
    assert_eq!(
        problems(&[r]),
        vec![(0, RuleField::Condition(0), Problem::EmptyValue)]
    );
    let mut r = ok();
    r.conditions = vec![from(TextOp::Contains, &"x".repeat(MAX_VALUE_BYTES + 1))];
    assert_eq!(
        problems(&[r]),
        vec![(0, RuleField::Condition(0), Problem::TooLong)]
    );

    let long_id = "x".repeat(65);
    for bad_id in ["", "has space", "ünï", "a\"b", long_id.as_str()] {
        let mut r = ok();
        r.id = bad_id.to_owned();
        assert_eq!(problems(&[r]), vec![(0, RuleField::Id, Problem::BadId)]);
    }
    assert_eq!(
        problems(&[ok(), ok()]),
        vec![(1, RuleField::Id, Problem::DuplicateId)]
    );
}

#[test]
fn folders_must_be_decoded_names() {
    let with = |folder: &str| rule("f", vec![from(TextOp::Is, "a@b.c")], vec![move_to(folder)]);
    assert_eq!(
        problems(&[with("Entw&APw-rfe")]),
        vec![(0, RuleField::Action(0), Problem::EncodedFolder)]
    );
    assert_eq!(
        problems(&[with("")]),
        vec![(0, RuleField::Action(0), Problem::NoFolder)]
    );
    for fine in [
        "Entwürfe",
        "R&D",
        "Tom&-Jerry",
        "Projects/Old \"Vendor\"",
        "a\\b",
        "日本語",
    ] {
        assert!(validate_rules(&[with(fine)]).is_ok(), "{fine:?}");
    }
}

#[test]
fn too_many_rules_or_too_large_a_script_is_refused() {
    let many: Vec<Rule> = (0..=MAX_RULES)
        .map(|i| {
            rule(
                &format!("r{i}"),
                vec![from(TextOp::Is, "a@b.c")],
                vec![Action::Flag],
            )
        })
        .collect();
    assert_eq!(write_script(&many), Err(WriteError::TooManyRules));
    let big: Vec<Rule> = (0..MAX_RULES)
        .map(|i| {
            rule(
                &format!("r{i}"),
                vec![from(TextOp::Is, &"v".repeat(MAX_VALUE_BYTES)); 2],
                vec![Action::Flag],
            )
        })
        .collect();
    assert!(matches!(
        write_script(&big),
        Err(WriteError::TooLarge { .. })
    ));
    let err: crate::Error = WriteError::TooManyRules.into();
    assert!(matches!(err, crate::Error::TooMany(_)));
    // An oversized script has its own field, never "too many rules".
    let err: crate::Error = write_script(&big).unwrap_err().into();
    assert!(
        matches!(err, crate::Error::InvalidConfig { field, .. } if field == SCRIPT_FIELD),
        "{err:?}"
    );
    let mail = crate::MailError::from_internal(&err, false);
    assert_eq!(
        (mail.code, mail.field),
        (crate::ErrorCode::TooLarge, Some(SCRIPT_FIELD))
    );
}

#[test]
fn conditions_actions_and_forwards_have_limits() {
    let forward = |i: usize| Action::ForwardTo {
        address: format!("f{i}@example.net"),
    };
    let at_limit = rule(
        "r0",
        vec![from(TextOp::Is, "a@b.c"); MAX_CONDITIONS],
        vec![
            Action::CopyTo {
                folder: "Archive".into(),
            };
            MAX_ACTIONS
        ],
    );
    assert_eq!(validate_rules(std::slice::from_ref(&at_limit)), Ok(()));
    let over = rule(
        "r0",
        vec![from(TextOp::Is, "a@b.c"); MAX_CONDITIONS + 1],
        vec![
            Action::CopyTo {
                folder: "Archive".into(),
            };
            MAX_ACTIONS + 1
        ],
    );
    let problems = validate_rules(&[over]).unwrap_err();
    assert_eq!(
        problems
            .iter()
            .map(|p| (p.field, p.problem))
            .collect::<Vec<_>>(),
        [
            (RuleField::Conditions, Problem::TooManyConditions),
            (RuleField::Actions, Problem::TooManyActions),
        ]
    );

    // 20 enabled forwarding rules; off ones do not count.
    let mut rules: Vec<Rule> = (0..MAX_FORWARDS)
        .map(|i| {
            rule(
                &format!("f{i}"),
                vec![from(TextOp::Is, "a@b.c")],
                vec![Action::Flag, forward(i)],
            )
        })
        .collect();
    rules.push(Rule {
        enabled: false,
        ..rule("off", vec![from(TextOp::Is, "a@b.c")], vec![forward(99)])
    });
    assert_eq!(validate_rules(&rules), Ok(()));
    rules.push(rule(
        "more",
        vec![from(TextOp::Is, "a@b.c")],
        vec![forward(21)],
    ));
    let problems = validate_rules(&rules).unwrap_err();
    assert_eq!(
        problems,
        [RuleProblem {
            rule: MAX_FORWARDS + 1,
            field: RuleField::Action(0),
            problem: Problem::TooManyForwards,
        }]
    );
    // The server's MAXREDIRECTS when it is smaller.
    let problems = forward_problems(&rules[..5], Some(4)).unwrap_err();
    assert_eq!(
        problems,
        [RuleProblem {
            rule: 4,
            field: RuleField::Action(1),
            problem: Problem::TooManyForwards,
        }]
    );
    assert_eq!(forward_problems(&rules[..4], Some(4)), Ok(()));
    assert!(forward_problems(&rules[..1], Some(0)).is_err());
    assert_eq!(forward_problems(&rules[..MAX_FORWARDS], Some(1000)), Ok(()));
    assert_eq!(
        serde_json::to_value(Problem::TooManyForwards).unwrap(),
        "too_many_forwards"
    );
}

// ------------------------------------------------------------------ injection

/// Text that would end a string, comment or block, or start a new command,
/// if it were written unescaped.
const NASTY: &[&str] = &[
    r#""; discard; #"#,
    r#"\"; redirect "evil@example.net"; #"#,
    r"ends in a backslash \",
    r#"} if true { redirect "evil@example.net"; } if false {"#,
    "/* comment */ discard;",
    "${hex:22} ${unicode:0022} encoded",
    "text:\r\n.\r\n",
    "# wemailit:rule {}",
    "Ünïcødé 日本 😀 \u{2028} \u{feff} ok",
];

#[test]
fn user_text_cannot_inject_sieve() {
    for nasty in NASTY {
        if nasty.chars().any(char::is_control) {
            // Line breaks are refused outright, in every text field.
            let r = rule("n", vec![from(TextOp::Contains, nasty)], vec![Action::Flag]);
            assert_eq!(
                problems(&[r]),
                vec![(0, RuleField::Condition(0), Problem::ControlCharacter)]
            );
            let mut r = rule("n", vec![from(TextOp::Is, "a@b.c")], vec![move_to(nasty)]);
            r.name = (*nasty).to_owned();
            assert_eq!(problems(&[r]).len(), 2);
            continue;
        }
        let mut r = rule(
            "n",
            vec![
                from(TextOp::Contains, nasty),
                Condition::Subject {
                    op: TextOp::BeginsWith,
                    value: (*nasty).to_owned(),
                },
                Condition::Header {
                    header: "X-Test".into(),
                    op: TextOp::MatchesPattern,
                    value: (*nasty).to_owned(),
                },
            ],
            vec![
                move_to(nasty),
                Action::CopyTo {
                    folder: (*nasty).to_owned(),
                },
            ],
        );
        r.name = (*nasty).to_owned();
        let script = write_script(std::slice::from_ref(&r)).unwrap();
        assert_same_shape(&script, &placeholder(&r));
        let strings = lex(&script).unwrap().strings;
        assert!(strings.contains(&(*nasty).to_owned()), "{script}");
        assert!(strings.contains(&format!("{}*", wildcard_literal(nasty))));
        assert_eq!(read_script(script.as_bytes()), ScriptReading::Ours(vec![r]));
    }
    let r = rule(
        "n",
        vec![from(TextOp::Is, "a@b.c")],
        vec![Action::ForwardTo {
            address: "evil@example.net\"; discard; #".into(),
        }],
    );
    assert_eq!(
        problems(&[r]),
        vec![(0, RuleField::Action(0), Problem::BadAddress)]
    );
}

#[test]
fn every_control_character_is_refused() {
    for c in (0u32..0x20).chain(0x7f..0xa0).filter_map(char::from_u32) {
        let text = format!("a{c}b");
        let mut r = rule(
            "c",
            vec![from(TextOp::Contains, &text)],
            vec![move_to(&text)],
        );
        r.name.clone_from(&text);
        assert_eq!(problems(&[r]).len(), 3, "U+{:04X}", c as u32);
    }
}

// --------------------------------------------------------------------- reader

#[test]
fn reads_back_exactly_what_it_wrote() {
    let rules = mockup_rules();
    let script = write_script(&rules).unwrap();
    assert_eq!(
        read_script(script.as_bytes()),
        ScriptReading::Ours(rules.clone())
    );
    // Line endings rewritten to LF change nothing.
    let lf = script.replace("\r\n", "\n");
    assert_eq!(read_script(lf.as_bytes()), ScriptReading::Ours(rules));
}

fn reason(script: &[u8]) -> Elsewhere {
    match read_script(script) {
        ScriptReading::MadeElsewhere {
            script: given,
            reason,
        } => {
            assert_eq!(given, script, "the script must come back unchanged");
            reason
        }
        other => panic!("not read as made elsewhere: {other:?}"),
    }
}

/// An empty or blank script can be overwritten (nothing to lose); one with
/// only comments cannot (someone wrote them).
#[test]
fn an_empty_script_is_nothing_but_comments_are_someones() {
    for blank in [&b""[..], b" \r\n\t", b"\r\n\r\n"] {
        assert_eq!(
            read_script(blank),
            ScriptReading::Nothing { script: blank },
            "{blank:?}"
        );
    }
    assert_eq!(reason(b"# my notes\r\n"), Elsewhere::NotWeMailIt);
    assert_eq!(reason(b"/* x */\r\n"), Elsewhere::NotWeMailIt);
}

/// Older and newer formats are told apart; a header whose version cannot be
/// read is not WeMailIt's; this version's header, changed, is `Changed`.
#[test]
fn format_versions_are_classified() {
    let ours = write_script(&mockup_rules()).unwrap();
    let with = |header: &str| ours.replacen("format 1.", header, 1);
    assert_eq!(
        reason(with("format 3.").as_bytes()),
        Elsewhere::NewerFormat(3)
    );
    // Format 2 is known (a script with a vacation reply), but always has one.
    assert_eq!(reason(with("format 2.").as_bytes()), Elsewhere::Changed);
    assert_eq!(
        reason(with("format 0.").as_bytes()),
        Elsewhere::OlderFormat(0)
    );
    assert_eq!(
        reason(with("format 123456789 and more").as_bytes()),
        Elsewhere::NewerFormat(123_456_789)
    );
    // Only the version: a future header may say anything after it.
    let digits_only = |v: &str| {
        let mut lines: Vec<&str> = ours.split("\r\n").collect();
        let header = format!("{HEADER_PREFIX}{v}");
        lines[0] = &header;
        reason(lines.join("\r\n").as_bytes())
    };
    assert_eq!(digits_only("3"), Elsewhere::NewerFormat(3));
    assert_eq!(digits_only("2"), Elsewhere::Changed);
    assert_eq!(digits_only("0"), Elsewhere::OlderFormat(0));
    assert_eq!(digits_only("1"), Elsewhere::Changed);
    for not_a_version in ["format 01.", "format .", "format 1234567890.", "format -1."] {
        assert_eq!(
            reason(with(not_a_version).as_bytes()),
            Elsewhere::NotWeMailIt,
            "{not_a_version}"
        );
    }
    assert_eq!(reason(with("format 1x.").as_bytes()), Elsewhere::Changed);
    let header_changed = ours.replacen("Edit these rules", "Edit those rules", 1);
    assert_eq!(reason(header_changed.as_bytes()), Elsewhere::Changed);
}

#[test]
fn anything_else_is_made_elsewhere_and_untouched() {
    let ours = write_script(&mockup_rules()).unwrap();

    assert_eq!(reason(b"require \"fileinto\";\xff\r\n"), Elsewhere::NotUtf8);
    assert_eq!(
        reason(&vec![b'#'; MAX_SCRIPT_BYTES + 1]),
        Elsewhere::TooLarge
    );
    let sogo = "require [\"fileinto\", \"vacation\"];\r\n\r\nif header :contains \"subject\" \"[Harbor]\" {\r\n  fileinto \"Projects/Harbor Migration\";\r\n}\r\n\r\nvacation :days 7 :subject \"Away\" \"I am away until Monday.\";\r\n";
    assert_eq!(reason(sogo.as_bytes()), Elsewhere::NotWeMailIt);
    let roundcube = "# rule:[Team Lists]\r\nif envelope :domain :is \"from\" \"lists.example.com\" {\r\n  fileinto \"Lists\";\r\n}\r\n";
    assert_eq!(reason(roundcube.as_bytes()), Elsewhere::NotWeMailIt);

    // Hand edits anywhere: the code, the JSON, a rule added, a comment.
    for (from, to) in [
        ("fileinto \"Invoices\";", "fileinto \"Spam\";"),
        ("\"folder\":\"Invoices\"", "\"folder\":\"Spam\""),
        (
            "# --- END WeMailIt rules ---",
            "redirect \"x@example.net\";\r\n# --- END WeMailIt rules ---",
        ),
        ("  stop;\r\n", ""),
        ("\"enabled\":false", "\"enabled\":true"),
        ("\"stop\":false}", "\"stop\":false,\"extra\":1}"),
        ("# --- BEGIN", "# my note\r\n# --- BEGIN"),
        ("addflag \"\\\\Seen\";", "addflag  \"\\\\Seen\";"),
    ] {
        assert!(ours.contains(from), "{from}");
        let edited = ours.replacen(from, to, 1);
        assert_eq!(
            reason(edited.as_bytes()),
            Elsewhere::Changed,
            "{from} -> {to}"
        );
    }
    let appended = format!("{ours}keep;\r\n");
    assert_eq!(reason(appended.as_bytes()), Elsewhere::Changed);
    let header_only = ours.lines().next().unwrap().to_owned();
    assert_eq!(reason(header_only.as_bytes()), Elsewhere::Changed);
    // JSON that is not a valid rule (fails validation when written again).
    let invalid = ours.replacen("\"name\":\"Invoices\"", "\"name\":\"\"", 1);
    assert_eq!(reason(invalid.as_bytes()), Elsewhere::Changed);
}

#[test]
fn the_stored_json_shape_is_stable() {
    // Scripts on servers hold this JSON: renaming a field or variant breaks
    // reading them back. Change FORMAT_VERSION when it must change.
    let json = serde_json::to_value(&mockup_rules()[3]).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "id": "r6", "name": "Large Files", "enabled": false, "match": "all",
            "conditions": [
                {"field": "size", "op": "larger_than", "amount": 10, "unit": "mb"},
                {"field": "has_attachment"}
            ],
            "actions": [{"action": "flag"}],
            "stop": false
        })
    );
}

#[test]
fn helpers_report_forwards_folders_and_extensions() {
    let rules = mockup_rules();
    assert_eq!(rules[2].forwards_to(), Some("dana.family@example.net"));
    assert_eq!(rules[0].forwards_to(), None);
    assert_eq!(rules[0].folders().collect::<Vec<_>>(), vec!["Invoices"]);
    assert_eq!(
        required_extensions(&rules[..1]),
        vec!["fileinto", "imap4flags"]
    );
    assert_eq!(required_extensions(&rules[2..3]), vec!["copy"]);
    assert_eq!(required_extensions(&[]), Vec::<&str>::new());
    let section = write_section(&rules).unwrap();
    assert!(section.body.starts_with(SECTION_BEGIN));
    assert!(section.body.ends_with(&format!("{SECTION_END}\r\n")));
    assert_eq!(section.requires, required_extensions(&rules));
}

// ------------------------------------------------------------ generated rules

/// A small deterministic generator (xorshift), so the test needs no crate.
struct Gen(u64);

impl Gen {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(n).unwrap()).unwrap()
    }
    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }
    fn text(&mut self, pool: &[&str]) -> String {
        let mut out = String::from("a");
        for _ in 0..self.below(12) {
            out.push_str(self.pick(pool));
        }
        out
    }
}

const POOL: &[&str] = &[
    "a", "Z", " ", "\"", "\\", "*", "?", "{", "}", ";", "#", "$", "/", ":", "[", "]", ",", "(",
    ")", "ü", "€", "😀", "&", "-", "\u{2028}", "\u{feff}", "\\\"", "\"\\", "*/", "/*", "text:",
];
/// Folder names: no `&` (it would sometimes form modified UTF-7).
const FOLDER_POOL: &[&str] = &[
    "a", "Z", " ", "\"", "\\", "*", "?", "{", "}", ";", "#", "/", ".", "ü", "日", "😀", "-",
];
const OPS: &[TextOp] = &[
    TextOp::Contains,
    TextOp::Is,
    TextOp::BeginsWith,
    TextOp::EndsWith,
    TextOp::MatchesPattern,
];

fn random_rule(g: &mut Gen, id: usize) -> Rule {
    let mut conditions = Vec::new();
    for _ in 0..=g.below(4) {
        let op = g.pick(OPS);
        conditions.push(match g.below(6) {
            0 => Condition::From {
                op,
                value: g.text(POOL),
            },
            1 => Condition::ToOrCc {
                op,
                value: g.text(POOL),
            },
            2 => Condition::Subject {
                op,
                value: g.text(POOL),
            },
            3 => Condition::Header {
                header: g
                    .pick(&["List-Id", "X-Spam", "Reply-To", "X-\"odd\"\\{}"])
                    .into(),
                op,
                value: g.text(POOL),
            },
            4 => Condition::Size {
                op: g.pick(&[SizeOp::LargerThan, SizeOp::SmallerThan]),
                amount: u32::try_from(g.below(999_999) + 1).unwrap(),
                unit: g.pick(&[SizeUnit::Kb, SizeUnit::Mb]),
            },
            _ => Condition::HasAttachment,
        });
    }
    let mut actions = Vec::new();
    match g.below(3) {
        0 => actions.push(move_to(&g.text(FOLDER_POOL))),
        1 => actions.push(Action::MoveToTrash {
            folder: g.text(FOLDER_POOL),
        }),
        _ => {}
    }
    if g.below(2) == 0 {
        actions.push(Action::CopyTo {
            folder: g.text(FOLDER_POOL),
        });
    }
    if g.below(3) == 0 {
        actions.push(Action::ForwardTo {
            address: format!("u{id}.x+y@example-{}.net", g.below(100)),
        });
    }
    if g.below(2) == 0 || actions.is_empty() {
        actions.push(if g.below(2) == 0 {
            Action::MarkRead
        } else {
            Action::Flag
        });
    }
    let n = actions.len();
    actions.swap(0, g.below(n));
    Rule {
        id: format!("id-{id}_{}", g.below(1000)),
        name: g.text(POOL),
        enabled: g.below(4) != 0,
        match_kind: g.pick(&[MatchKind::All, MatchKind::Any]),
        conditions,
        actions,
        stop: g.below(3) == 0,
    }
}

/// The same rules with every piece of user text replaced by a plain word:
/// the script's structure must not depend on what was typed.
fn placeholder(rule: &Rule) -> String {
    let mut r = rule.clone();
    r.name = "x".into();
    for c in &mut r.conditions {
        match c {
            Condition::From { value, .. }
            | Condition::ToOrCc { value, .. }
            | Condition::Subject { value, .. } => *value = "x".into(),
            Condition::Header { header, value, .. } => {
                *header = "X".into();
                *value = "x".into();
            }
            _ => {}
        }
    }
    for a in &mut r.actions {
        match a {
            Action::MoveTo { folder }
            | Action::CopyTo { folder }
            | Action::MoveToTrash { folder } => {
                *folder = "x".into();
            }
            Action::ForwardTo { address } => *address = "x@x.x".into(),
            _ => {}
        }
    }
    write_script(&[r]).unwrap()
}

#[test]
fn generated_rules_round_trip_and_keep_their_shape() {
    let mut g = Gen(0x9e37_79b9_7f4a_7c15);
    for round in 0..60 {
        let rules: Vec<Rule> = (0..=g.below(6)).map(|i| random_rule(&mut g, i)).collect();
        // Both shapes the writer has (ASCII and Unicode case-insensitivity).
        let options = WriteOptions {
            unicode_casemap: round % 2 == 1,
        };
        let script =
            write_script_with(&rules, options).unwrap_or_else(|e| panic!("round {round}: {e:?}"));
        assert_eq!(
            read_script(script.as_bytes()),
            ScriptReading::Ours(rules.clone()),
            "round {round}"
        );
        assert!(lex(&script).is_ok(), "round {round}");
        // Each rule on its own keeps the structure of its placeholder twin,
        // and every value comes back out of the Sieve strings intact.
        for rule in &rules {
            let alone = write_script(std::slice::from_ref(rule)).unwrap();
            assert_same_shape(&alone, &placeholder(rule));
            let strings = lex(&alone).unwrap().strings;
            for c in &rule.conditions {
                let (Condition::From { op, value }
                | Condition::ToOrCc { op, value }
                | Condition::Subject { op, value }
                | Condition::Header { op, value, .. }) = c
                else {
                    continue;
                };
                let expected = match op {
                    TextOp::Contains | TextOp::Is | TextOp::MatchesPattern => value.clone(),
                    TextOp::BeginsWith => format!("{}*", wildcard_literal(value)),
                    TextOp::EndsWith => format!("*{}", wildcard_literal(value)),
                };
                assert!(strings.contains(&expected), "{expected:?} in {alone}");
            }
            for folder in rule.folders() {
                assert!(strings.contains(&folder.to_owned()));
            }
        }
    }
}

#[test]
fn quoting_round_trips_through_the_lexer() {
    let mut g = Gen(42);
    for _ in 0..500 {
        let text = g.text(POOL);
        let lexed = lex(&format!("x {};", quoted(&text))).unwrap();
        assert_eq!(lexed.strings, vec![text]);
    }
}

// ------------------------------------------------- a minimal Sieve lexer (tests)

/// What a script is made of, comments dropped: the kinds of tokens in order
/// (strings as `"`), and the decoded strings.
struct Lexed {
    shape: Vec<String>,
    strings: Vec<String>,
}

fn assert_same_shape(script: &str, twin: &str) {
    let a = lex(script).unwrap();
    let b = lex(twin).unwrap();
    assert_eq!(a.shape, b.shape, "\n{script}\n---\n{twin}");
}

/// RFC 5228 section 2: hash and bracketed comments, quoted strings (with `\`
/// escapes), multi-line `text:` strings, identifiers, tags, numbers and
/// punctuation. Line breaks must be CRLF.
fn lex(script: &str) -> Result<Lexed, String> {
    let chars: Vec<char> = script.chars().collect();
    let mut i = 0;
    let mut out = Lexed {
        shape: Vec::new(),
        strings: Vec::new(),
    };
    while i < chars.len() {
        let c = chars[i];
        match c {
            ' ' | '\t' => i += 1,
            '\r' => {
                if chars.get(i + 1) != Some(&'\n') {
                    return Err("bare CR".into());
                }
                i += 2;
            }
            '\n' => return Err("bare LF".into()),
            '#' => {
                while i < chars.len() && chars[i] != '\r' && chars[i] != '\n' {
                    i += 1;
                }
            }
            '/' if chars.get(i + 1) == Some(&'*') => {
                i += 2;
                while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                    i += 1;
                }
                i += 2;
            }
            '"' => {
                let mut s = String::new();
                i += 1;
                loop {
                    let Some(&c) = chars.get(i) else {
                        return Err("unterminated string".into());
                    };
                    i += 1;
                    match c {
                        '"' => break,
                        '\\' => {
                            s.push(*chars.get(i).ok_or("dangling escape")?);
                            i += 1;
                        }
                        c => s.push(c),
                    }
                }
                out.shape.push("\"".into());
                out.strings.push(s);
            }
            '[' | ']' | '(' | ')' | '{' | '}' | ',' | ';' => {
                out.shape.push(c.to_string());
                i += 1;
            }
            ':' | 'a'..='z' | 'A'..='Z' | '_' | '0'..='9' => {
                let start = i;
                i += 1;
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                if word == "text" && chars.get(i) == Some(&':') {
                    return Err("multi-line string".into());
                }
                out.shape.push(word);
            }
            other => return Err(format!("unexpected {other:?}")),
        }
    }
    Ok(out)
}

// ------------------------------------------------------------ review fix pass

#[test]
fn plain_addresses_are_still_accepted() {
    for good in [
        "a@b.co",
        "dana.family@example.net",
        "o'brien+tag@mail.example-1.com",
        "x_y-z!#$%&*/=?^`{|}~@xn--bcher-kva.de",
    ] {
        let r = rule(
            "a",
            vec![from(TextOp::Is, "a@b.c")],
            vec![Action::ForwardTo {
                address: good.into(),
            }],
        );
        assert!(validate_rules(&[r]).is_ok(), "{good:?}");
    }
}

#[test]
fn unicode_case_is_used_when_the_server_offers_it() {
    assert_eq!(
        WriteOptions::for_server(&["fileinto"]),
        WriteOptions::default()
    );
    let options = WriteOptions::for_server(&["fileinto", "Comparator-i;unicode-casemap"]);
    assert!(options.unicode_casemap);

    let rules = mockup_rules();
    let script = write_script_with(&rules, options).unwrap();
    assert!(
        script.contains(
            r#"require ["fileinto", "copy", "imap4flags", "mime", "comparator-i;unicode-casemap"];"#
        ),
        "{script}"
    );
    assert!(script.contains(
        r#"address :all :comparator "i;unicode-casemap" :contains "from" "billing@example.com""#
    ));
    assert!(script.contains(r#"header :comparator "i;unicode-casemap" :contains "List-Id""#));
    // Size and attachment tests take no comparator.
    assert!(script.contains("allof (size :over 10M,"));
    assert_eq!(
        read_script(script.as_bytes()),
        ScriptReading::Ours(rules.clone())
    );
    // Without text conditions nothing extra is required.
    let only_size = &rules[3..];
    let script = write_script_with(only_size, options).unwrap();
    assert!(!script.contains("unicode-casemap"), "{script}");
    // Mixing the shapes is not something the writer produces.
    let ascii = write_script(&rules).unwrap();
    let mixed = ascii.replacen(
        r#"address :all :contains "from""#,
        r#"address :all :comparator "i;unicode-casemap" :contains "from""#,
        1,
    );
    assert_eq!(reason(mixed.as_bytes()), Elsewhere::Changed);
}

/// A section must not go into a script under which `${…}` expands.
#[test]
fn sections_check_the_host_scripts_extensions() {
    let plain = write_section(&mockup_rules()).unwrap();
    assert_eq!(
        plain.check_host_requires(&["variables", "fileinto"]),
        Ok(())
    );

    let with_dollar = rule(
        "d",
        vec![from(TextOp::Contains, "${hex:22}")],
        vec![Action::Flag],
    );
    let section = write_section(&[with_dollar]).unwrap();
    assert_eq!(
        section.check_host_requires(&["fileinto", "vacation"]),
        Ok(())
    );
    for host in [["variables"], ["Encoded-Character"]] {
        let err = section.check_host_requires(&host).unwrap_err();
        assert!(matches!(err, WriteError::WouldExpand { .. }), "{err:?}");
    }
    for (header, folder) in [("X-${a}", "f"), ("X", "Box ${b}")] {
        let r = rule(
            "e",
            vec![Condition::Header {
                header: header.into(),
                op: TextOp::Is,
                value: "v".into(),
            }],
            vec![move_to(folder)],
        );
        let section = write_section(&[r]).unwrap();
        assert!(section.check_host_requires(&["variables"]).is_err());
    }
}

#[test]
fn too_many_forwarding_rules_give_a_warning() {
    let forwarding = |id: &str, enabled: bool| Rule {
        enabled,
        ..rule(
            id,
            vec![from(TextOp::Is, "a@b.c")],
            vec![Action::ForwardTo {
                address: format!("{id}@example.net"),
            }],
        )
    };
    let rules = vec![
        forwarding("f1", true),
        forwarding("f2", true),
        forwarding("f3", false),
        rule("n", vec![from(TextOp::Is, "a@b.c")], vec![Action::Flag]),
    ];
    assert_eq!(forward_limit_warning(&rules, None), None);
    assert_eq!(forward_limit_warning(&rules, Some(2)), None);
    assert_eq!(
        forward_limit_warning(&rules, Some(1)),
        Some(ForwardLimitWarning {
            forwarding_rules: 2,
            max_redirects: 1
        })
    );
    // A warning, not an error: the script is still written.
    assert!(write_script(&rules).is_ok());
}
