//! The Vacation Reply service against the fake IMAP and ManageSieve
//! servers: reading, saving on and off, keeping the filter rules (and the
//! filters keeping the reply), a vacation reply made elsewhere, servers
//! without the extensions, and a change on the server while editing.
//! Nothing leaves `127.0.0.1`.

use std::time::Duration;

use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
use crate::engine::{Engine, OwnerHandle, Scope};
use crate::error::ErrorCode;
use crate::filters::{FilterContent, FiltersSave, FiltersState, SaveOutcome};
use crate::imap::fake::{FakeConfig, FakeServer, FakeTls, TestCert};
use crate::imap::session::Connector;
use crate::managesieve::fake::{FakeSieve, FakeSieveConfig, Hook};
use crate::managesieve::{ManageSieveConnector, WEMAILIT_SCRIPT};
use crate::model::AccountId;
use crate::owner::OwnerId;
use crate::secret::Secret;
use crate::sieve::vacation::Foreign;
use crate::sieve::{
    read_ours, Action, Condition, MatchKind, Rule, TextOp, Vacation, VacationField, VacationInput,
    VacationProblem,
};
use crate::tls::{config_with_roots, TlsSource};
use crate::vacation::{
    VacationContent, VacationInfo, VacationSave, VacationSaveOutcome, VacationSet, VacationState,
};

const USER: &str = "ada@example.org";
const PASSWORD: &str = "correct \"horse\" battery\\staple";

struct Setup {
    handle: OwnerHandle,
    _scope: Scope,
    _imap: FakeServer,
    sieve: FakeSieve,
    account: AccountId,
}

async fn setup_with(config: FakeSieveConfig) -> Setup {
    let cert = TestCert::new(&["127.0.0.1"]);
    let sieve = FakeSieve::start(FakeSieveConfig {
        tls: FakeTls::StartTls(cert.server_config.clone()),
        ..config
    })
    .await;
    let imap = FakeServer::start(FakeConfig {
        user: USER.into(),
        password: PASSWORD.into(),
        ..FakeConfig::default()
    })
    .await;
    let tls = TlsSource::Fixed(config_with_roots(vec![cert.cert.clone()]).unwrap());
    let connector =
        ManageSieveConnector::for_tests(tls, Duration::from_secs(5)).with_sieve_port(sieve.port);
    let scope = Engine::with_sieve_time(
        Connector::for_tests(TlsSource::Platform, true),
        connector,
        Duration::from_secs(120),
    );
    let handle = scope.for_owner(OwnerId::local());
    let mut account = AccountConfig::mailcow("Ada", USER, "127.0.0.1");
    account.imap = ServerEndpoint::new("127.0.0.1", imap.port, TransportSecurity::None);
    account.smtp = ServerEndpoint::new("127.0.0.1", 1, TransportSecurity::None);
    let account = handle
        .add_account(account, Secret::from(PASSWORD))
        .await
        .unwrap()
        .id;
    Setup {
        handle,
        _scope: scope,
        _imap: imap,
        sieve,
        account,
    }
}

async fn setup() -> Setup {
    setup_with(FakeSieveConfig::default()).await
}

fn input() -> VacationInput {
    VacationInput {
        enabled: true,
        first_day: None,
        last_day: None,
        subject: "Away".into(),
        message: "I am away until Monday.".into(),
        days: 7,
        addresses: Vec::new(),
    }
}

fn dated() -> VacationInput {
    VacationInput {
        first_day: Some("2026-12-21".into()),
        last_day: Some("2027-01-03".into()),
        ..input()
    }
}

fn rule() -> Rule {
    Rule {
        id: "r1".into(),
        name: "Invoices".into(),
        enabled: true,
        match_kind: MatchKind::All,
        conditions: vec![Condition::From {
            op: TextOp::Contains,
            value: "billing@".into(),
        }],
        actions: vec![Action::MoveTo {
            folder: "Invoices".into(),
        }],
        stop: false,
    }
}

impl Setup {
    async fn info(&self) -> VacationInfo {
        self.handle.vacation(self.account).await.unwrap()
    }

    async fn ready(&self) -> VacationSet {
        match self.info().await.state {
            VacationState::Ready(set) => *set,
            other => panic!("not ready: {other:?}"),
        }
    }

    async fn save(&self, version: &str, vacation: VacationInput) -> VacationSaveOutcome {
        self.handle
            .save_vacation(
                self.account,
                VacationSave {
                    version: version.into(),
                    time_zone: Some("Europe/Berlin".into()),
                    vacation,
                },
            )
            .await
            .unwrap()
    }

    fn writes(&self) -> usize {
        self.sieve.with(|s| {
            s.commands
                .iter()
                .filter(|c| matches!(c.as_str(), "PUTSCRIPT" | "SETACTIVE"))
                .count()
        })
    }

    fn stored(&self) -> Vec<u8> {
        self.sieve
            .with(|s| s.scripts.get(WEMAILIT_SCRIPT).cloned().unwrap_or_default())
    }

    fn never_deleted(&self) {
        self.sieve.with(|s| {
            assert!(
                !s.commands
                    .iter()
                    .any(|c| c == "DELETESCRIPT" || c == "RENAMESCRIPT"),
                "{:?}",
                s.commands
            );
        });
    }
}

fn editable(set: &VacationSet) -> Option<&Vacation> {
    match &set.content {
        VacationContent::Editable(v) => v.as_ref(),
        other @ VacationContent::MadeElsewhere { .. } => panic!("not editable: {other:?}"),
    }
}

fn saved(outcome: VacationSaveOutcome) -> (VacationSet, Vacation, Option<Vacation>) {
    match outcome {
        VacationSaveOutcome::Saved {
            vacation,
            saved,
            replaced,
            ..
        } => (*vacation, *saved, replaced.map(|r| *r)),
        other => panic!("not saved: {other:?}"),
    }
}

#[tokio::test]
async fn on_off_and_on_again_keep_the_text() {
    let s = setup().await;
    let info = s.info().await;
    assert_eq!(info.main_address, USER);
    assert_eq!(info.addresses, [USER]);
    let set = s.ready().await;
    assert!(set.supported && set.dates);
    assert_eq!(editable(&set), None);
    assert_eq!(set.code, None);

    // On, with dates.
    let (set, v, before) = saved(s.save(&set.version, dated()).await);
    assert_eq!(before, None);
    assert!(v.enabled);
    assert_eq!(v.addresses, [USER]);
    assert_eq!(editable(&set), Some(&v));
    assert!(set.code.as_deref().unwrap().contains("vacation :days 7"));
    let stored = s.stored();
    assert!(stored.starts_with(b"# WeMailIt filters, format 2."));
    assert_eq!(
        s.sieve.with(|f| f.active.clone()).as_deref(),
        Some(WEMAILIT_SCRIPT)
    );
    assert_eq!(s.ready().await, set);

    // Off: the text stays in the script.
    let (set, off, before) = saved(
        s.save(
            &set.version,
            VacationInput {
                enabled: false,
                ..dated()
            },
        )
        .await,
    );
    assert_eq!(before, Some(v.clone()));
    assert!(!off.enabled);
    assert_eq!(off.message, v.message);
    let text = String::from_utf8(s.stored()).unwrap();
    assert!(text.contains("if allof (false,"));
    assert!(text.contains("I am away until Monday."));

    // Undo: on again, as before.
    let (_, again, _) = saved(s.save(&set.version, dated()).await);
    assert_eq!(again, v);
    s.never_deleted();
}

#[tokio::test]
async fn the_rules_are_kept_and_the_filters_keep_the_reply() {
    let s = setup().await;
    let filters = s.handle.filters(s.account).await.unwrap();
    let FiltersState::Ready(set) = filters.state else {
        panic!("not ready");
    };
    let SaveOutcome::Saved { filters, .. } = s
        .handle
        .save_filters(
            s.account,
            FiltersSave {
                version: set.version,
                rules: vec![rule()],
            },
        )
        .await
        .unwrap()
    else {
        panic!("filters not saved");
    };
    // The same version for both: one script.
    let vac = s.ready().await;
    assert_eq!(vac.version, filters.version);
    let (vac, v, _) = saved(s.save(&vac.version, input()).await);
    let ours = read_ours(&s.stored()).unwrap();
    assert_eq!(ours.rules, [rule()]);
    assert_eq!(ours.vacation.as_ref(), Some(&v));

    // A filters save keeps the reply.
    let SaveOutcome::Saved { filters, .. } = s
        .handle
        .save_filters(
            s.account,
            FiltersSave {
                version: vac.version,
                rules: Vec::new(),
            },
        )
        .await
        .unwrap()
    else {
        panic!("filters not saved");
    };
    assert!(matches!(filters.content, FilterContent::Editable { ref rules } if rules.is_empty()));
    let ours = read_ours(&s.stored()).unwrap();
    assert_eq!(ours.rules.len(), 0);
    assert_eq!(ours.vacation, Some(v));
    // The script before is kept as wemailit-previous.
    assert!(s
        .sieve
        .with(|f| f.scripts.contains_key("wemailit-previous")));
    s.never_deleted();
}

#[tokio::test]
async fn invalid_fields_are_refused_before_connecting() {
    let s = setup().await;
    let set = s.ready().await;
    let before = s.sieve.with(|f| f.commands.len());
    let outcome = s
        .save(
            &set.version,
            VacationInput {
                subject: "a\r\n:days 1".into(),
                message: "m".repeat(4001),
                days: 31,
                ..input()
            },
        )
        .await;
    let VacationSaveOutcome::Invalid(issues) = outcome else {
        panic!("not invalid: {outcome:?}");
    };
    let fields: Vec<_> = issues.iter().map(|i| (i.field, i.problem)).collect();
    assert_eq!(
        fields,
        [
            (VacationField::Subject, VacationProblem::ControlCharacter),
            (VacationField::Message, VacationProblem::TooLong),
            (VacationField::Days, VacationProblem::BadDays),
        ]
    );
    assert_eq!(s.sieve.with(|f| f.commands.len()), before);
    // Not one of the account's addresses.
    let outcome = s
        .save(
            &set.version,
            VacationInput {
                addresses: vec!["boss@example.org".into()],
                ..input()
            },
        )
        .await;
    assert!(matches!(outcome, VacationSaveOutcome::Invalid(_)));
    // A version WeMailIt never gave.
    let err = s
        .handle
        .save_vacation(
            s.account,
            VacationSave {
                version: String::new(),
                time_zone: None,
                vacation: input(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(s.writes(), 0);
}

#[tokio::test]
async fn a_change_on_the_server_while_editing_is_not_overwritten() {
    let s = setup().await;
    let set = s.ready().await;
    let (set, _, _) = saved(s.save(&set.version, input()).await);
    let writes = s.writes();
    // Changed between loading the page and saving.
    let theirs = s.stored();
    let mut changed = theirs.clone();
    changed.extend_from_slice(b"\r\n");
    s.sieve.with(|f| {
        f.scripts.insert(WEMAILIT_SCRIPT.into(), changed);
    });
    let outcome = s
        .save(
            &set.version,
            VacationInput {
                enabled: false,
                ..input()
            },
        )
        .await;
    assert_eq!(outcome, VacationSaveOutcome::ChangedElsewhere);
    assert_eq!(s.writes(), writes);

    // Changed during the save, after the first read.
    s.sieve.with(|f| {
        f.scripts.insert(WEMAILIT_SCRIPT.into(), theirs.clone());
    });
    let set = s.ready().await;
    // After the first read of the save, at its second LISTSCRIPTS (the
    // fake counts them over all sessions).
    let nth = s
        .sieve
        .with(|f| f.commands.iter().filter(|c| *c == "LISTSCRIPTS").count())
        + 1;
    s.sieve.with(|f| {
        f.hook = Some(Hook {
            command: "LISTSCRIPTS",
            nth,
            run: Box::new(|f| {
                f.scripts
                    .insert(WEMAILIT_SCRIPT.into(), b"keep;\r\n".to_vec());
            }),
        });
    });
    let outcome = s
        .save(
            &set.version,
            VacationInput {
                enabled: false,
                ..input()
            },
        )
        .await;
    assert_eq!(outcome, VacationSaveOutcome::ChangedElsewhere);
    assert_eq!(s.writes(), writes);
    assert_eq!(s.stored(), b"keep;\r\n");
}

#[tokio::test]
async fn a_vacation_reply_made_elsewhere_is_read_only() {
    let s = setup().await;
    let sogo = b"require [\"vacation\"];\r\nvacation :days 5 :subject \"Out of office\" \"Back soon.\";\r\n";
    s.sieve.with(|f| {
        f.scripts.insert("sogo".into(), sogo.to_vec());
        f.active = Some("sogo".into());
    });
    let set = s.ready().await;
    let VacationContent::MadeElsewhere { script, found } = &set.content else {
        panic!("editable");
    };
    assert_eq!(script.script, "sogo");
    let Foreign::Read(found) = found else {
        panic!("not read");
    };
    assert_eq!(found.subject.as_deref(), Some("Out of office"));
    assert_eq!(found.days, Some(5));
    assert_eq!(found.message.as_deref(), Some("Back soon."));
    assert_eq!(set.code, None);
    let outcome = s.save(&set.version, input()).await;
    assert_eq!(outcome, VacationSaveOutcome::ReadOnly);
    assert_eq!(s.writes(), 0);
    assert_eq!(
        s.sieve.with(|f| f.scripts.get("sogo").cloned()),
        Some(sogo.to_vec())
    );
}

#[tokio::test]
async fn servers_without_the_extensions() {
    // No date or relational: dates are refused, a reply without them works.
    let s = setup_with(FakeSieveConfig {
        extensions: "fileinto vacation imap4flags copy mime".into(),
        ..FakeSieveConfig::default()
    })
    .await;
    let set = s.ready().await;
    assert!(set.supported && !set.dates);
    let outcome = s.save(&set.version, dated()).await;
    assert_eq!(
        outcome,
        VacationSaveOutcome::MissingExtensions(vec!["date".into(), "relational".into()])
    );
    assert_eq!(s.writes(), 0);
    let (_, v, _) = saved(s.save(&set.version, input()).await);
    assert_eq!(v.dates, None);

    // No vacation at all.
    let s = setup_with(FakeSieveConfig {
        extensions: "fileinto imap4flags copy mime".into(),
        ..FakeSieveConfig::default()
    })
    .await;
    let set = s.ready().await;
    assert!(!set.supported);
    let outcome = s.save(&set.version, input()).await;
    assert_eq!(
        outcome,
        VacationSaveOutcome::MissingExtensions(vec!["vacation".into()])
    );
    assert_eq!(s.writes(), 0);
}

#[tokio::test]
async fn saving_it_unchanged_writes_nothing() {
    let s = setup().await;
    let set = s.ready().await;
    let (set, v, _) = saved(s.save(&set.version, input()).await);
    let writes = s.writes();
    let (again, same, before) = saved(s.save(&set.version, input()).await);
    assert_eq!(same, v);
    assert_eq!(before, Some(v));
    assert_eq!(again.version, set.version);
    assert_eq!(s.writes(), writes);
}

impl Setup {
    async fn save_rules(&self, rules: Vec<Rule>) {
        let FiltersState::Ready(set) = self.handle.filters(self.account).await.unwrap().state
        else {
            panic!("not ready");
        };
        let outcome = self
            .handle
            .save_filters(
                self.account,
                FiltersSave {
                    version: set.version,
                    rules,
                },
            )
            .await
            .unwrap();
        assert!(matches!(outcome, SaveOutcome::Saved { .. }), "{outcome:?}");
    }

    async fn save_in(
        &self,
        version: &str,
        time_zone: Option<&str>,
        vacation: VacationInput,
    ) -> Result<VacationSaveOutcome, crate::error::MailError> {
        self.handle
            .save_vacation(
                self.account,
                VacationSave {
                    version: version.into(),
                    time_zone: time_zone.map(str::to_owned),
                    vacation,
                },
            )
            .await
    }
}

/// Rule `i` of many: a distinct id and name, a long value.
fn long_rule(i: usize, value_bytes: usize) -> Rule {
    Rule {
        id: format!("r{i}"),
        name: format!("Rule {i}"),
        conditions: vec![Condition::From {
            op: TextOp::Contains,
            value: format!("{i:04}{}", "x".repeat(value_bytes - 4)),
        }],
        ..rule()
    }
}

#[tokio::test]
async fn a_vacation_save_keeps_the_order_of_the_rules() {
    let s = setup().await;
    let rules: Vec<Rule> = (0..5).rev().map(|i| long_rule(i, 10)).collect();
    s.save_rules(rules.clone()).await;
    let set = s.ready().await;
    let (_, v, _) = saved(s.save(&set.version, dated()).await);
    let ours = read_ours(&s.stored()).unwrap();
    assert_eq!(ours.rules, rules);
    assert_eq!(ours.vacation, Some(v));
    // And again after switching it off.
    let set = s.ready().await;
    saved(
        s.save(
            &set.version,
            VacationInput {
                enabled: false,
                ..dated()
            },
        )
        .await,
    );
    assert_eq!(read_ours(&s.stored()).unwrap().rules, rules);
}

#[tokio::test]
async fn a_reply_that_makes_the_script_too_large_is_refused_and_nothing_is_written() {
    use crate::sieve::{
        prepare_vacation, write_script, write_script_full, MAX_SCRIPT_BYTES, SCRIPT_FIELD,
    };
    let long = VacationInput {
        message: "ü".repeat(4000),
        ..input()
    };
    let vacation =
        prepare_vacation(&long, Some("Europe/Berlin"), USER, &[USER.to_owned()]).unwrap();
    // As many rules as fit without the reply, but not with it.
    let all: Vec<Rule> = (0..500).map(|i| long_rule(i, 1000)).collect();
    let k = (1..=all.len())
        .rev()
        // (Room left for the account's own write options.)
        .find(|&k| write_script(&all[..k]).is_ok_and(|t| t.len() + 2000 <= MAX_SCRIPT_BYTES))
        .unwrap();
    let rules = all[..k].to_vec();
    assert!(
        write_script_full(
            &rules,
            Some(&vacation),
            crate::sieve::WriteOptions::default()
        )
        .is_err(),
        "the reply fits after all"
    );
    // A mail server that takes larger scripts than WeMailIt writes.
    let s = setup().await;
    s.sieve.with(|f| f.quota = 4 * MAX_SCRIPT_BYTES);
    s.save_rules(rules.clone()).await;
    let before = s.stored();
    let writes = s.writes();
    let set = s.ready().await;
    let err = s
        .save_in(&set.version, Some("Europe/Berlin"), long)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::TooLarge);
    assert_eq!(err.field, Some(SCRIPT_FIELD));
    assert_eq!(s.stored(), before);
    assert_eq!(s.writes(), writes);
    assert_eq!(read_ours(&s.stored()).unwrap().rules, rules);
}

#[tokio::test]
async fn without_a_zone_the_stored_one_is_kept() {
    let s = setup().await;
    let set = s.ready().await;
    // Days without a zone, and none stored: the zone is asked for.
    let outcome = s.save_in(&set.version, None, dated()).await.unwrap();
    let VacationSaveOutcome::Invalid(issues) = outcome else {
        panic!("not invalid: {outcome:?}");
    };
    assert_eq!(
        issues
            .iter()
            .map(|i| (i.field, i.problem))
            .collect::<Vec<_>>(),
        [(VacationField::TimeZone, VacationProblem::UnknownZone)]
    );
    assert_eq!(s.writes(), 0);
    // Stored in Asia/Kolkata; other days without a zone keep it.
    let (set, _, _) = saved(
        s.save_in(&set.version, Some("Asia/Kolkata"), dated())
            .await
            .unwrap(),
    );
    let (_, v, _) = saved(
        s.save_in(
            &set.version,
            None,
            VacationInput {
                first_day: Some("2026-12-22".into()),
                ..dated()
            },
        )
        .await
        .unwrap(),
    );
    let d = v.dates.unwrap();
    assert_eq!(
        (d.first.as_str(), d.zone.as_str()),
        ("2026-12-22", "Asia/Kolkata")
    );
    assert_eq!(d.first_offset, "+0530");
    // An old version without a zone is a change elsewhere, not a field problem.
    let outcome = s.save_in(&set.version, None, dated()).await.unwrap();
    assert_eq!(outcome, VacationSaveOutcome::ChangedElsewhere);
}
