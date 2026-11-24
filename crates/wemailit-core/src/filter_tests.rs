//! The Filters service against the fake IMAP and ManageSieve servers: reading,
//! the read-compare-write save, the states that are not errors, and the
//! connect policy's ManageSieve rule. Nothing leaves `127.0.0.1`.

use std::time::Duration;

use crate::config::{AccountConfig, FilterServer, ServerEndpoint, TransportSecurity};
use crate::engine::{Engine, OwnerHandle, Scope};
use crate::error::ErrorCode;
use crate::filters::{FilterContent, FilterSet, FiltersSave, FiltersState, SaveOutcome};
use crate::imap::fake::{FakeConfig, FakeServer, FakeTls, TestCert};
use crate::imap::session::Connector;
use crate::managesieve::fake::{FakeSieve, FakeSieveConfig};
use crate::managesieve::{ManageSieveConnector, PREVIOUS_SCRIPT, WEMAILIT_SCRIPT};
use crate::model::AccountId;
use crate::net::{ConnectPolicy, Dialer};
use crate::owner::OwnerId;
use crate::secret::Secret;
use crate::sieve::{
    write_script_with, Action, Condition, Elsewhere, MatchKind, Problem, Rule, RuleField,
    RuleProblem, TextOp, WriteOptions,
};
use crate::tls::{config_with_roots, TlsSource};

const USER: &str = "ada@example.org";
const PASSWORD: &str = "correct \"horse\" battery\\staple";

struct Setup {
    handle: OwnerHandle,
    _scope: Scope,
    imap: FakeServer,
    sieve: FakeSieve,
    account: AccountId,
}

fn closed_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

/// An account on fake IMAP and ManageSieve servers. `policy`: the dialer of
/// the filter service from the IMAP and ManageSieve fakes' ports (default:
/// desktop). `sieve_port`: where it is asked
/// (default: the fake's).
async fn setup_with(
    config: FakeSieveConfig,
    policy: Option<&dyn Fn(u16, u16) -> ConnectPolicy>,
    sieve_port: Option<u16>,
) -> Setup {
    setup_timed(config, policy, sieve_port, Duration::from_secs(120)).await
}

/// [`setup_with`] with another time limit for a filters read or save.
async fn setup_timed(
    config: FakeSieveConfig,
    policy: Option<&dyn Fn(u16, u16) -> ConnectPolicy>,
    sieve_port: Option<u16>,
    filters_time: Duration,
) -> Setup {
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
    let mut connector = ManageSieveConnector::for_tests(tls, Duration::from_secs(5))
        .with_sieve_port(sieve_port.unwrap_or(sieve.port));
    if let Some(policy) = policy {
        connector = connector.with_test_dialer(Dialer::new(policy(imap.port, sieve.port)));
    }
    let scope = Engine::with_sieve_time(
        Connector::for_tests(TlsSource::Platform, true),
        connector,
        filters_time,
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
        imap,
        sieve,
        account,
    }
}

async fn setup() -> Setup {
    setup_with(FakeSieveConfig::default(), None, None).await
}

fn rule(id: &str, value: &str, actions: Vec<Action>) -> Rule {
    Rule {
        id: id.into(),
        name: format!("Rule {id}"),
        enabled: true,
        match_kind: MatchKind::All,
        conditions: vec![Condition::From {
            op: TextOp::Contains,
            value: value.into(),
        }],
        actions,
        stop: false,
    }
}

fn move_to(folder: &str) -> Vec<Action> {
    vec![Action::MoveTo {
        folder: folder.into(),
    }]
}

impl Setup {
    async fn ready(&self) -> FilterSet {
        let filters = self.handle.filters(self.account).await.unwrap();
        assert_eq!(filters.host, "127.0.0.1");
        match filters.state {
            FiltersState::Ready(set) => set,
            other => panic!("not ready: {other:?}"),
        }
    }

    async fn save(&self, version: &str, rules: Vec<Rule>) -> SaveOutcome {
        self.handle
            .save_filters(
                self.account,
                FiltersSave {
                    version: version.into(),
                    rules,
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

fn editable(set: &FilterSet) -> &[Rule] {
    match &set.content {
        FilterContent::Editable { rules } => rules,
        other @ FilterContent::MadeElsewhere(_) => panic!("not editable: {other:?}"),
    }
}

fn our_script(rules: &[Rule]) -> Vec<u8> {
    // The fake does not offer `comparator-i;unicode-casemap`: the default shape.
    write_script_with(rules, WriteOptions::default())
        .unwrap()
        .into_bytes()
}

#[tokio::test]
async fn a_mailbox_without_scripts_gets_wemailit_made_active() {
    let s = setup().await;
    let set = s.ready().await;
    assert_eq!(set.version, "none");
    assert_eq!(editable(&set), &[] as &[_]);
    assert!(set.attachments, "the fake offers mime");
    assert_eq!(set.max_redirects, Some(4));

    let rules = vec![rule("r1", "billing@", move_to("Archive"))];
    let SaveOutcome::Saved {
        filters, warnings, ..
    } = s.save("none", rules.clone()).await
    else {
        panic!("not saved");
    };
    assert!(!warnings);
    assert_eq!(editable(&filters), rules.as_slice());
    assert_ne!(filters.version, "none");
    assert_eq!(
        s.sieve.with(|f| f.active.clone()).as_deref(),
        Some("wemailit")
    );
    assert_eq!(
        s.sieve.with(|f| f.scripts.get(WEMAILIT_SCRIPT).cloned()),
        Some(our_script(&rules))
    );
    // Nothing to keep yet.
    assert!(s.sieve.with(|f| !f.scripts.contains_key(PREVIOUS_SCRIPT)));
    let commands = s.sieve.with(|f| f.commands.clone());
    for expected in ["CHECKSCRIPT", "HAVESPACE", "PUTSCRIPT", "SETACTIVE"] {
        assert!(commands.iter().any(|c| c == expected), "{commands:?}");
    }
    // The read back is the version returned.
    assert_eq!(s.ready().await.version, filters.version);
    s.never_deleted();
}

#[tokio::test]
async fn each_save_keeps_the_one_before_as_wemailit_previous() {
    let s = setup().await;
    let first = vec![rule("r1", "a@", move_to("Archive"))];
    let SaveOutcome::Saved { filters, .. } = s.save("none", first.clone()).await else {
        panic!("not saved");
    };
    let second = vec![
        rule("r1", "a@", move_to("Archive")),
        rule("r2", "b@", vec![Action::Flag]),
    ];
    let SaveOutcome::Saved {
        filters: after,
        replaced,
        previous_not_kept,
        ..
    } = s.save(&filters.version, second.clone()).await
    else {
        panic!("not saved");
    };
    assert_eq!(editable(&after), second.as_slice());
    // The rules in effect before, as read in this save.
    assert_eq!(replaced, first);
    assert!(!previous_not_kept);
    let scripts = s.sieve.with(|f| f.scripts.clone());
    assert_eq!(scripts.get(PREVIOUS_SCRIPT), Some(&our_script(&first)));
    assert_eq!(scripts.get(WEMAILIT_SCRIPT), Some(&our_script(&second)));
    // The previous version is never active.
    assert_eq!(
        s.sieve.with(|f| f.active.clone()).as_deref(),
        Some("wemailit")
    );
    assert!(after
        .scripts
        .iter()
        .any(|x| x.name == PREVIOUS_SCRIPT && !x.active));

    // Saving exactly the same writes nothing, so the previous version stays.
    let writes = s.writes();
    let SaveOutcome::Saved { filters: same, .. } = s.save(&after.version, second.clone()).await
    else {
        panic!("not saved");
    };
    assert_eq!(same.version, after.version);
    assert_eq!(s.writes(), writes);
    assert_eq!(
        s.sieve.with(|f| f.scripts.get(PREVIOUS_SCRIPT).cloned()),
        Some(our_script(&first))
    );
    s.never_deleted();
}

#[tokio::test]
async fn a_change_made_elsewhere_meanwhile_is_never_overwritten() {
    let s = setup().await;
    let SaveOutcome::Saved { filters, .. } = s
        .save("none", vec![rule("r1", "a@", move_to("Archive"))])
        .await
    else {
        panic!("not saved");
    };
    // Another WeMailIt saves other rules.
    let theirs = our_script(&[rule("x", "them@", vec![Action::MarkRead])]);
    s.sieve.with(|f| {
        f.scripts.insert(WEMAILIT_SCRIPT.into(), theirs.clone());
    });
    let writes = s.writes();
    let outcome = s
        .save(&filters.version, vec![rule("r2", "b@", vec![Action::Flag])])
        .await;
    assert_eq!(outcome, SaveOutcome::ChangedElsewhere);
    assert_eq!(s.writes(), writes);
    assert_eq!(
        s.sieve.with(|f| f.scripts.get(WEMAILIT_SCRIPT).cloned()),
        Some(theirs)
    );
    // Loading the new version shows their rules.
    let set = s.ready().await;
    assert_ne!(set.version, filters.version);
    assert_eq!(editable(&set)[0].id, "x");
    // A version WeMailIt never gave is refused.
    let err = s
        .handle
        .save_filters(
            s.account,
            FiltersSave {
                version: String::new(),
                rules: Vec::new(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[tokio::test]
async fn a_script_made_elsewhere_is_read_only_and_never_written() {
    let s = setup().await;
    let sogo = b"require [\"fileinto\"];\r\n# rule:[Team]\r\nif header :contains \"subject\" \"[Harbor]\" {\r\n  redirect \"archive@vault.example\";\r\n}\r\n";
    s.sieve.with(|f| {
        f.scripts.insert("sogo".into(), sogo.to_vec());
        f.active = Some("sogo".into());
    });
    let set = s.ready().await;
    let FilterContent::MadeElsewhere(made) = &set.content else {
        panic!("editable: {set:?}");
    };
    assert_eq!(made.script, "sogo");
    assert_eq!(made.reason, Elsewhere::NotWeMailIt);
    assert_eq!(made.text.as_deref().map(str::as_bytes), Some(&sogo[..]));
    assert!(made.forwards_mail);
    assert_eq!(set.forward_limit, None);

    let writes = s.writes();
    let outcome = s
        .save(&set.version, vec![rule("r1", "a@", move_to("Archive"))])
        .await;
    assert_eq!(outcome, SaveOutcome::ReadOnly);
    assert_eq!(s.writes(), writes);
    assert_eq!(s.sieve.with(|f| f.active.clone()).as_deref(), Some("sogo"));
    assert!(s.sieve.with(|f| !f.scripts.contains_key(WEMAILIT_SCRIPT)));

    // WeMailIt's own script with one line added elsewhere: read-only too.
    let mut changed = our_script(&[rule("r1", "a@", move_to("Archive"))]);
    changed.extend_from_slice(b"keep;\r\n");
    s.sieve.with(|f| {
        f.scripts.insert(WEMAILIT_SCRIPT.into(), changed);
        f.active = Some(WEMAILIT_SCRIPT.into());
    });
    let set = s.ready().await;
    let FilterContent::MadeElsewhere(made) = &set.content else {
        panic!("editable: {set:?}");
    };
    assert_eq!(made.reason, Elsewhere::Changed);
    assert!(!made.forwards_mail);
    assert_eq!(
        s.save(&set.version, Vec::new()).await,
        SaveOutcome::ReadOnly
    );
    s.never_deleted();
}

#[tokio::test]
async fn a_script_the_server_refuses_changes_nothing() {
    let s = setup().await;
    // The fake refuses any script containing BROKEN.
    let outcome = s
        .save("none", vec![rule("r1", "BROKEN", move_to("Archive"))])
        .await;
    assert_eq!(outcome, SaveOutcome::NotAccepted { quota: false });
    assert_eq!(s.writes(), 0);
    assert!(s.sieve.with(|f| f.scripts.is_empty()));
    // Over quota at CHECKSCRIPT.
    s.sieve.with(|f| f.quota = 10);
    let outcome = s
        .save("none", vec![rule("r1", "a@", move_to("Archive"))])
        .await;
    assert_eq!(outcome, SaveOutcome::NotAccepted { quota: true });
    assert_eq!(s.writes(), 0);
    // Accepted with warnings: saved, the warning only flagged.
    s.sieve.with(|f| f.quota = 100_000);
    let SaveOutcome::Saved { warnings, .. } = s
        .save("none", vec![rule("r1", "WARN", move_to("Archive"))])
        .await
    else {
        panic!("not saved");
    };
    assert!(warnings);
}

#[tokio::test]
async fn no_space_on_the_server_changes_nothing() {
    // Without CHECKSCRIPT, HAVESPACE answers first.
    let s = setup_with(
        FakeSieveConfig {
            version: false,
            ..FakeSieveConfig::default()
        },
        None,
        None,
    )
    .await;
    s.sieve.with(|f| f.quota = 10);
    let outcome = s
        .save("none", vec![rule("r1", "a@", move_to("Archive"))])
        .await;
    assert_eq!(outcome, SaveOutcome::NoSpace);
    assert_eq!(s.writes(), 0);
    let commands = s.sieve.with(|f| f.commands.clone());
    assert!(!commands.iter().any(|c| c == "CHECKSCRIPT"), "{commands:?}");
    assert!(commands.iter().any(|c| c == "HAVESPACE"), "{commands:?}");
}

#[tokio::test]
async fn rules_the_server_cannot_run_are_refused_before_writing() {
    let s = setup_with(
        FakeSieveConfig {
            extensions: "fileinto copy".into(),
            ..FakeSieveConfig::default()
        },
        None,
        None,
    )
    .await;
    let set = s.ready().await;
    assert!(!set.attachments);
    let outcome = s
        .save("none", vec![rule("r1", "a@", vec![Action::MarkRead])])
        .await;
    assert_eq!(
        outcome,
        SaveOutcome::MissingExtensions(vec!["imap4flags".into()])
    );
    let mut attachment = rule("r2", "a@", move_to("Archive"));
    attachment.conditions = vec![Condition::HasAttachment];
    assert_eq!(
        s.save("none", vec![attachment]).await,
        SaveOutcome::MissingExtensions(vec!["mime".into()])
    );
    assert_eq!(s.writes(), 0);
}

#[tokio::test]
async fn invalid_rules_are_refused_without_connecting() {
    let s = setup().await;
    let mut bad = rule("r1", "", move_to(""));
    bad.name = " ".into();
    let SaveOutcome::Invalid(problems) = s.save("none", vec![bad]).await else {
        panic!("accepted");
    };
    assert!(problems.len() >= 3, "{problems:?}");
    assert!(s.sieve.with(|f| f.commands.is_empty()));
    let too_many = (0..=crate::sieve::MAX_RULES)
        .map(|i| rule(&format!("r{i}"), "a@", move_to("Archive")))
        .collect();
    let err = s
        .handle
        .save_filters(
            s.account,
            FiltersSave {
                version: "none".into(),
                rules: too_many,
            },
        )
        .await
        .unwrap_err();
    assert_eq!((err.code, err.field), (ErrorCode::TooLarge, None));
    // Rules whose script is too large: their own field, nothing connected.
    let big = (0..crate::sieve::MAX_RULES)
        .map(|i| {
            let mut r = rule(&format!("r{i}"), &"v".repeat(1000), move_to("Archive"));
            r.conditions = vec![r.conditions[0].clone(); 2];
            r
        })
        .collect();
    let err = s
        .handle
        .save_filters(
            s.account,
            FiltersSave {
                version: "none".into(),
                rules: big,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        (err.code, err.field),
        (ErrorCode::TooLarge, Some(crate::sieve::SCRIPT_FIELD))
    );
    assert!(s.sieve.with(|f| f.commands.is_empty()));
}

#[tokio::test]
async fn a_previous_script_made_elsewhere_is_never_replaced() {
    let s = setup().await;
    let SaveOutcome::Saved { filters, .. } = s
        .save("none", vec![rule("r1", "a@", move_to("Archive"))])
        .await
    else {
        panic!("not saved");
    };
    s.sieve.with(|f| {
        f.scripts
            .insert(PREVIOUS_SCRIPT.into(), b"# mine\r\nkeep;\r\n".to_vec());
    });
    let writes = s.writes();
    let outcome = s
        .save(&filters.version, vec![rule("r2", "b@", vec![Action::Flag])])
        .await;
    assert_eq!(outcome, SaveOutcome::NameTaken(PREVIOUS_SCRIPT.into()));
    assert_eq!(s.writes(), writes);
}

#[tokio::test]
async fn forwarding_past_the_servers_limit_is_warned_about() {
    let s = setup().await;
    let rules: Vec<Rule> = (0..5)
        .map(|i| {
            rule(
                &format!("f{i}"),
                "a@",
                vec![Action::ForwardTo {
                    address: format!("f{i}@example.net"),
                }],
            )
        })
        .collect();
    // Saving more than the server's MAXREDIRECTS (the fake's 4) is refused,
    // on the fifth forward, before anything is written.
    let SaveOutcome::Invalid(problems) = s.save("none", rules.clone()).await else {
        panic!("saved");
    };
    assert_eq!(
        problems,
        [RuleProblem {
            rule: 4,
            field: RuleField::Action(0),
            problem: Problem::TooManyForwards,
        }]
    );
    assert_eq!(s.writes(), 0);
    let SaveOutcome::Saved { filters, .. } = s.save("none", rules[..4].to_vec()).await else {
        panic!("not saved");
    };
    assert_eq!(filters.forward_limit, None);
    // A script saved elsewhere with more is read with the warning.
    s.sieve.with(|f| {
        f.scripts.insert(WEMAILIT_SCRIPT.into(), our_script(&rules));
    });
    let warning = s.ready().await.forward_limit.unwrap();
    assert_eq!((warning.forwarding_rules, warning.max_redirects), (5, 4));
}

#[tokio::test]
async fn a_server_without_managesieve_is_a_state_not_an_error() {
    let s = setup_with(FakeSieveConfig::default(), None, Some(closed_port())).await;
    let filters = s.handle.filters(s.account).await.unwrap();
    assert_eq!(filters.state, FiltersState::Unavailable);
    assert_eq!(
        s.save("none", vec![rule("r1", "a@", move_to("Archive"))])
            .await,
        SaveOutcome::Unavailable
    );
    // Something that is not ManageSieve on the port (here the IMAP fake).
    let imap_port = s.imap.port;
    let other = setup_with(FakeSieveConfig::default(), None, Some(imap_port)).await;
    let filters = other.handle.filters(other.account).await.unwrap();
    assert_eq!(filters.state, FiltersState::Unavailable);
}

#[tokio::test]
async fn a_refused_sign_in_is_a_state_not_an_error() {
    let s = setup().await;
    s.sieve
        .with(|f| f.auth_reply = Some("NO \"Sieve is off for this mailbox\"".into()));
    let filters = s.handle.filters(s.account).await.unwrap();
    assert_eq!(filters.state, FiltersState::SignInRefused);
    assert_eq!(s.save("none", Vec::new()).await, SaveOutcome::SignInRefused);
    // The server says it cannot check now: an error worded for ManageSieve,
    // without its text.
    s.sieve
        .with(|f| f.auth_reply = Some("NO (TRYLATER) \"secret-banner\"".into()));
    let err = s.handle.filters(s.account).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::ServerRejected);
    assert!(err.message.contains("ManageSieve"), "{err:?}");
    assert!(!err.message.contains("secret-banner"), "{err:?}");
    assert!(!err.message.contains("IMAP"), "{err:?}");
}

/// The server policy: port 4190 is no mail port, yet the account's own mail
/// host may be asked on it, with the IMAP endpoint's allow-list entry, and
/// nothing else.
#[tokio::test]
async fn the_server_policy_allows_the_filter_service_of_the_mail_host_only() {
    // No entry for 127.0.0.1 at all: refused as an error, not "unavailable".
    let s = setup_with(
        FakeSieveConfig::default(),
        Some(&|_, _| ConnectPolicy::server()),
        None,
    )
    .await;
    let err = s.handle.filters(s.account).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::ConnectionFailed);
    assert!(err.message.contains("ManageSieve"), "{err:?}");
    assert!(s.sieve.with(|f| f.commands.is_empty()));

    // An entry for another port of the host: refused too.
    let other_port = |imap: u16, _: u16| {
        ConnectPolicy::server()
            .allow_endpoint("127.0.0.1", imap.wrapping_add(1), true)
            .unwrap()
    };
    let s = setup_with(FakeSieveConfig::default(), Some(&other_port), None).await;
    assert!(s.handle.filters(s.account).await.is_err());
    assert!(s.sieve.with(|f| f.commands.is_empty()));

    // The administrator's entry for the IMAP endpoint covers its filter
    // service (on the ManageSieve port, here the fake's).
    let imap_entry = |imap: u16, _: u16| {
        ConnectPolicy::server()
            .allow_endpoint("127.0.0.1", imap, true)
            .unwrap()
    };
    let s = setup_with(FakeSieveConfig::default(), Some(&imap_entry), None).await;
    let set = s.ready().await;
    assert_eq!(set.version, "none");
}

#[test]
fn the_managesieve_rule_names_one_host_and_one_port() {
    let policy = ConnectPolicy::server()
        .allow_endpoint("mail.example.org", 993, true)
        .unwrap();
    // The account's host on the ManageSieve port.
    assert!(policy
        .check_managesieve(
            "mail.example.org",
            4190,
            "Mail.Example.org.",
            993,
            4190,
            false
        )
        .is_ok());
    // Another host, or another port, is refused.
    assert!(policy
        .check_managesieve(
            "other.example.org",
            4190,
            "mail.example.org",
            993,
            4190,
            false
        )
        .is_err());
    assert!(policy
        .check_managesieve(
            "mail.example.org",
            4191,
            "mail.example.org",
            993,
            4190,
            false
        )
        .is_err());
    // Only while the IMAP endpoint itself is allowed.
    assert!(policy
        .check_managesieve(
            "mail.example.org",
            4190,
            "mail.example.org",
            1143,
            4190,
            false
        )
        .is_err());
    // 4190 is no mail port: IMAP or SMTP to it stays refused.
    assert!(!crate::net::STANDARD_MAIL_PORTS.contains(&4190));
    assert!(policy
        .check_endpoint_port("mail.example.org", 4190)
        .is_err());
    assert!(policy.check_port(4190).is_err());
    // Addresses are vetted as the IMAP endpoint's: private ones only with the
    // endpoint's private-network entry, never metadata.
    let private: std::net::IpAddr = "10.0.0.5".parse().unwrap();
    assert!(policy
        .check_endpoint_address("mail.example.org", 993, private)
        .is_ok());
    let metadata: std::net::IpAddr = "169.254.169.254".parse().unwrap();
    assert!(policy
        .check_endpoint_address("mail.example.org", 993, metadata)
        .is_err());
    let plain = ConnectPolicy::server();
    assert!(plain
        .check_managesieve(
            "mail.example.org",
            4190,
            "mail.example.org",
            993,
            4190,
            false
        )
        .is_ok());
    assert!(plain
        .check_endpoint_address("mail.example.org", 993, private)
        .is_err());
}

// ------------------------------------------------------------ save order

impl Setup {
    /// How many commands named `name` the fake has seen.
    fn count(&self, name: &str) -> usize {
        self.sieve
            .with(|f| f.commands.iter().filter(|c| *c == name).count())
    }

    fn script(&self, name: &str) -> Option<Vec<u8>> {
        self.sieve.with(|f| f.scripts.get(name).cloned())
    }

    fn active(&self) -> Option<String> {
        self.sieve.with(|f| f.active.clone())
    }

    /// Puts `scripts` on the fake, `active` the active one.
    fn put(&self, scripts: &[(&str, Vec<u8>)], active: Option<&str>) {
        self.sieve.with(|f| {
            for (name, content) in scripts {
                f.scripts.insert((*name).into(), content.clone());
            }
            f.active = active.map(str::to_owned);
        });
    }
}

#[tokio::test]
async fn an_active_previous_version_is_replaced_by_the_new_rules_never_by_older_ones() {
    let s = setup().await;
    let oldest = vec![rule("o", "old@", move_to("Old"))];
    let in_effect = vec![rule("p", "prev@", move_to("Prev"))];
    // The user made `wemailit-previous` active elsewhere (going back).
    s.put(
        &[
            (WEMAILIT_SCRIPT, our_script(&oldest)),
            (PREVIOUS_SCRIPT, our_script(&in_effect)),
        ],
        Some(PREVIOUS_SCRIPT),
    );
    let set = s.ready().await;
    assert_eq!(editable(&set), in_effect.as_slice());
    let new = vec![rule("n", "new@", move_to("New"))];
    let SaveOutcome::Saved {
        filters, replaced, ..
    } = s.save(&set.version, new.clone()).await
    else {
        panic!("not saved");
    };
    assert_eq!(replaced, in_effect);
    assert_eq!(editable(&filters), new.as_slice());
    assert_eq!(s.active().as_deref(), Some(WEMAILIT_SCRIPT));
    assert_eq!(s.script(WEMAILIT_SCRIPT), Some(our_script(&new)));
    // The rules that were in effect stay the previous version: only one
    // script was written, the new one.
    assert_eq!(s.script(PREVIOUS_SCRIPT), Some(our_script(&in_effect)));
    assert_eq!(s.count("PUTSCRIPT"), 1);
    s.never_deleted();
}

#[tokio::test]
async fn the_previous_version_is_the_rules_in_effect_not_an_inactive_wemailit() {
    let s = setup().await;
    // An inactive WeMailIt script (switched off elsewhere): not in effect.
    let inactive = vec![rule("i", "off@", move_to("Off"))];
    s.put(&[(WEMAILIT_SCRIPT, our_script(&inactive))], None);
    let set = s.ready().await;
    assert_eq!(set.version, "none");
    let new = vec![rule("n", "new@", move_to("New"))];
    let SaveOutcome::Saved { replaced, .. } = s.save("none", new.clone()).await else {
        panic!("not saved");
    };
    assert_eq!(replaced, Vec::<Rule>::new());
    assert_eq!(s.script(WEMAILIT_SCRIPT), Some(our_script(&new)));
    assert_eq!(s.active().as_deref(), Some(WEMAILIT_SCRIPT));
    assert_eq!(s.script(PREVIOUS_SCRIPT), None);
}

#[tokio::test]
async fn a_refused_script_without_checkscript_leaves_the_previous_version_alone() {
    let s = setup_with(
        FakeSieveConfig {
            version: false,
            ..FakeSieveConfig::default()
        },
        None,
        None,
    )
    .await;
    let first = vec![rule("r1", "a@", move_to("Archive"))];
    let second = vec![rule("r2", "b@", move_to("Archive"))];
    let SaveOutcome::Saved { filters, .. } = s.save("none", first.clone()).await else {
        panic!("not saved");
    };
    let SaveOutcome::Saved { filters, .. } = s.save(&filters.version, second.clone()).await else {
        panic!("not saved");
    };
    assert_eq!(s.script(PREVIOUS_SCRIPT), Some(our_script(&first)));
    let writes = s.writes();
    // Refused at PUTSCRIPT (no CHECKSCRIPT on this server).
    let outcome = s
        .save(
            &filters.version,
            vec![rule("r3", "BROKEN", move_to("Archive"))],
        )
        .await;
    assert_eq!(outcome, SaveOutcome::NotAccepted { quota: false });
    assert_eq!(s.writes(), writes + 1, "only the refused PUTSCRIPT");
    assert_eq!(s.script(PREVIOUS_SCRIPT), Some(our_script(&first)));
    assert_eq!(s.script(WEMAILIT_SCRIPT), Some(our_script(&second)));
    assert_eq!(s.active().as_deref(), Some(WEMAILIT_SCRIPT));
    assert_eq!(s.count("CHECKSCRIPT"), 0);
}

#[tokio::test]
async fn a_previous_version_that_cannot_be_kept_is_saved_with_a_warning() {
    let s = setup().await;
    let first = vec![rule("r1", "a@", move_to("Archive"))];
    let SaveOutcome::Saved { filters, .. } = s.save("none", first.clone()).await else {
        panic!("not saved");
    };
    s.sieve
        .with(|f| f.refuse_put = Some(PREVIOUS_SCRIPT.to_owned()));
    let second = vec![rule("r2", "b@", vec![Action::Flag])];
    let SaveOutcome::Saved {
        filters: after,
        warnings,
        previous_not_kept,
        ..
    } = s.save(&filters.version, second.clone()).await
    else {
        panic!("not saved");
    };
    assert!(previous_not_kept && warnings);
    assert_eq!(editable(&after), second.as_slice());
    assert_eq!(s.script(WEMAILIT_SCRIPT), Some(our_script(&second)));
    assert_eq!(s.script(PREVIOUS_SCRIPT), None);
    assert_eq!(s.ready().await.version, after.version);
}

#[tokio::test]
async fn an_inactive_wemailit_script_made_elsewhere_is_never_replaced() {
    let s = setup().await;
    let theirs = b"# my own script\r\nkeep;\r\n".to_vec();
    s.put(&[(WEMAILIT_SCRIPT, theirs.clone())], None);
    let set = s.ready().await;
    let outcome = s
        .save(&set.version, vec![rule("r1", "a@", move_to("Archive"))])
        .await;
    assert_eq!(outcome, SaveOutcome::NameTaken(WEMAILIT_SCRIPT.into()));
    assert_eq!(s.writes(), 0);
    assert_eq!(s.script(WEMAILIT_SCRIPT), Some(theirs));
    assert_eq!(s.active(), None);
}

#[tokio::test]
async fn another_programs_active_script_is_never_switched_off() {
    let s = setup().await;
    let rules = vec![rule("r1", "a@", move_to("Archive"))];
    // Empty, under another name.
    s.put(&[("roundcube", Vec::new())], Some("roundcube"));
    let set = s.ready().await;
    let FilterContent::MadeElsewhere(made) = &set.content else {
        panic!("editable: {set:?}");
    };
    assert_eq!(
        (made.script.as_str(), made.reason),
        ("roundcube", Elsewhere::NotWeMailIt)
    );
    assert_eq!(
        s.save(&set.version, rules.clone()).await,
        SaveOutcome::ReadOnly
    );
    assert_eq!(s.active().as_deref(), Some("roundcube"));

    // Exactly WeMailIt's rules, under another name (copied or renamed).
    s.put(&[("copy", our_script(&rules))], Some("copy"));
    let set = s.ready().await;
    let FilterContent::MadeElsewhere(made) = &set.content else {
        panic!("editable: {set:?}");
    };
    assert_eq!(
        (made.script.as_str(), made.reason),
        ("copy", Elsewhere::Changed)
    );
    assert_eq!(
        s.save(&set.version, rules.clone()).await,
        SaveOutcome::ReadOnly
    );
    assert_eq!(s.active().as_deref(), Some("copy"));
    assert_eq!(s.writes(), 0);

    // No active script, others there but inactive: WeMailIt's is made
    // active, the others are left as they are.
    s.put(&[], None);
    let set = s.ready().await;
    assert_eq!(set.version, "none");
    let SaveOutcome::Saved { .. } = s.save("none", rules.clone()).await else {
        panic!("not saved");
    };
    assert_eq!(s.active().as_deref(), Some(WEMAILIT_SCRIPT));
    assert_eq!(s.script("roundcube"), Some(Vec::new()));
    assert_eq!(s.script("copy"), Some(our_script(&rules)));
    s.never_deleted();
}

#[tokio::test]
async fn a_change_just_before_the_write_is_noticed() {
    let s = setup().await;
    let SaveOutcome::Saved { filters, .. } = s
        .save("none", vec![rule("r1", "a@", move_to("Archive"))])
        .await
    else {
        panic!("not saved");
    };
    let theirs = our_script(&[rule("x", "them@", vec![Action::MarkRead])]);
    let changed = theirs.clone();
    // After the first read of the save, at its second LISTSCRIPTS.
    let nth = s.count("LISTSCRIPTS") + 1;
    s.sieve.with(|f| {
        f.hook = Some(crate::managesieve::fake::Hook {
            command: "LISTSCRIPTS",
            nth,
            run: Box::new(move |f| {
                f.scripts.insert(WEMAILIT_SCRIPT.into(), changed);
            }),
        });
    });
    let writes = s.writes();
    let outcome = s
        .save(&filters.version, vec![rule("r2", "b@", vec![Action::Flag])])
        .await;
    assert_eq!(outcome, SaveOutcome::ChangedElsewhere);
    assert_eq!(s.writes(), writes);
    assert_eq!(s.script(WEMAILIT_SCRIPT), Some(theirs));
    // The hook ran (after CHECKSCRIPT and HAVESPACE, right before the write).
    assert!(s.sieve.with(|f| f.hook.is_none()));
}

#[tokio::test]
async fn a_second_save_at_the_same_time_is_refused_as_busy() {
    let s = setup().await;
    s.sieve.with(|f| {
        f.stall = Some(("CHECKSCRIPT".into(), Duration::from_millis(1500)));
    });
    let first = s.save("none", vec![rule("r1", "a@", move_to("Archive"))]);
    let second = async {
        while s.count("CHECKSCRIPT") == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        s.handle
            .save_filters(
                s.account,
                FiltersSave {
                    version: "none".into(),
                    rules: vec![rule("r2", "b@", vec![Action::Flag])],
                },
            )
            .await
    };
    let (first, second) = tokio::join!(first, second);
    assert!(matches!(first, SaveOutcome::Saved { .. }), "{first:?}");
    let err = second.unwrap_err();
    assert_eq!(err.code, ErrorCode::Busy);
    assert_eq!(s.count("CHECKSCRIPT"), 1, "the second never connected");
    // Done: the next save may run.
    s.sieve.with(|f| f.stall = None);
    let set = s.ready().await;
    assert!(matches!(
        s.save(&set.version, Vec::new()).await,
        SaveOutcome::Saved { .. }
    ));
}

#[tokio::test]
async fn reads_and_saves_end_at_their_time_limit() {
    let s = setup_timed(
        FakeSieveConfig::default(),
        None,
        None,
        Duration::from_millis(300),
    )
    .await;
    s.sieve.with(|f| {
        f.stall = Some(("LISTSCRIPTS".into(), Duration::from_secs(3)));
    });
    let started = std::time::Instant::now();
    let err = s.handle.filters(s.account).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Timeout);
    assert!(err.message.contains("ManageSieve"), "{err:?}");
    let err = s
        .handle
        .save_filters(
            s.account,
            FiltersSave {
                version: "none".into(),
                rules: vec![rule("r1", "a@", move_to("Archive"))],
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Timeout);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "waited the stall out"
    );
    assert_eq!(s.writes(), 0);
}

#[tokio::test]
async fn what_the_client_cannot_fix_is_never_load_again() {
    let s = setup().await;
    // An active script with a name WeMailIt cannot use.
    let long = "n".repeat(300);
    s.put(&[(long.as_str(), b"keep;".to_vec())], Some(long.as_str()));
    let err = s.handle.filters(s.account).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::ServerRejected, "{err:?}");
    assert!(err.message.contains("ManageSieve"), "{err:?}");
    s.put(&[], None);
    // A saved password with a NUL cannot be sent: the sign-in is refused.
    s.handle
        .set_password(s.account, Secret::from("a\0b"))
        .await
        .unwrap();
    let signed_in = s.count("AUTHENTICATE");
    let filters = s.handle.filters(s.account).await.unwrap();
    assert_eq!(filters.state, FiltersState::SignInRefused);
    assert_eq!(s.save("none", Vec::new()).await, SaveOutcome::SignInRefused);
    assert_eq!(s.count("AUTHENTICATE"), signed_in, "nothing was sent");
}

// ------------------------------------------------------- filter server setting

/// The account's own filter server (Server Settings): used when set, the
/// IMAP host on 4190 again when cleared.
#[tokio::test]
async fn a_custom_filter_server_is_used_until_it_is_cleared() {
    // Nothing answers where the default would be asked.
    let s = setup_with(FakeSieveConfig::default(), None, Some(closed_port())).await;
    let filters = s.handle.filters(s.account).await.unwrap();
    assert_eq!(filters.state, FiltersState::Unavailable);
    assert!(!filters.custom_server);
    assert_eq!(filters.port, 4190);

    let custom = FilterServer::new("127.0.0.1", s.sieve.port);
    let saved = s
        .handle
        .set_filter_server(s.account, Some(custom.clone()))
        .await
        .unwrap();
    assert_eq!(saved.config.filters, Some(custom));
    let filters = s.handle.filters(s.account).await.unwrap();
    assert!(filters.custom_server);
    assert_eq!(
        (filters.host.as_str(), filters.port),
        ("127.0.0.1", s.sieve.port)
    );
    let set = match filters.state {
        FiltersState::Ready(set) => set,
        other => panic!("not ready: {other:?}"),
    };
    // Saving goes there too.
    let rules = vec![rule("r1", "billing@", move_to("Archive"))];
    assert!(matches!(
        s.save(&set.version, rules).await,
        SaveOutcome::Saved { .. }
    ));
    assert!(s.writes() > 0);

    // The IMAP host on 4190 is the default: stored as no setting at all.
    let saved = s
        .handle
        .set_filter_server(s.account, Some(FilterServer::new("127.0.0.1.", 4190)))
        .await
        .unwrap();
    assert_eq!(saved.config.filters, None);
    let saved = s.handle.set_filter_server(s.account, None).await.unwrap();
    assert_eq!(saved.config.filters, None);
    let filters = s.handle.filters(s.account).await.unwrap();
    assert_eq!(filters.state, FiltersState::Unavailable);
    assert!(!filters.custom_server);

    // Invalid settings are refused and nothing changes.
    for (host, port) in [("", 4190), ("bad host", 4190), ("127.0.0.1", 0)] {
        let err = s
            .handle
            .set_filter_server(s.account, Some(FilterServer::new(host, port)))
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput, "{host}:{port}");
    }
    let filters = s.handle.filters(s.account).await.unwrap();
    assert!(!filters.custom_server);
    // Only for the owner's own accounts.
    let other = s
        .handle
        .set_filter_server(AccountId(s.account.0 + 1000), None)
        .await;
    assert_eq!(other.unwrap_err().code, ErrorCode::NotFound);
}

/// On the server preset a custom filter server must pass the same rules as a
/// mail server endpoint a person enters: 4190 and other ports only when the
/// administrator allowed them, loopback and private addresses only with the
/// administrator's entry for that host.
#[tokio::test]
async fn a_custom_filter_server_passes_the_mail_server_policy() {
    // The IMAP endpoint is allowed; the filter server's port is not.
    let imap_only = |imap: u16, _: u16| {
        ConnectPolicy::server()
            .allow_endpoint("127.0.0.1", imap, true)
            .unwrap()
    };
    let s = setup_with(FakeSieveConfig::default(), Some(&imap_only), None).await;
    let custom = FilterServer::new("127.0.0.1", s.sieve.port);
    let err = s
        .handle
        .set_filter_server(s.account, Some(custom.clone()))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput, "{err:?}");
    assert_eq!(err.field, Some("filters.port"), "{err:?}");
    // 4190 itself is no mail port either.
    let err = s
        .handle
        .set_filter_server(
            s.account,
            Some(FilterServer::new("sieve.example.org", 4190)),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput, "{err:?}");
    // Not stored, and nothing contacted the custom host.
    let filters = s.handle.filters(s.account).await.unwrap();
    assert!(!filters.custom_server);

    // The port allowed in general, but not the address: loopback is refused
    // when connecting, before anything is sent.
    let port_only = |imap: u16, sieve: u16| {
        ConnectPolicy::server()
            .allow_endpoint("127.0.0.1", imap, true)
            .unwrap()
            .allow_port(sieve)
            .unwrap()
    };
    let s = setup_with(
        FakeSieveConfig::default(),
        Some(&port_only),
        Some(closed_port()),
    )
    .await;
    let custom = FilterServer::new("127.0.0.1", s.sieve.port);
    s.handle
        .set_filter_server(s.account, Some(custom))
        .await
        .unwrap();
    let err = s.handle.filters(s.account).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::ConnectionFailed, "{err:?}");
    assert!(err.message.contains("ManageSieve"), "{err:?}");
    assert!(s.sieve.with(|f| f.commands.is_empty()));

    // The administrator's entry for exactly this host and port allows it.
    let entry = |imap: u16, sieve: u16| {
        ConnectPolicy::server()
            .allow_endpoint("127.0.0.1", imap, true)
            .unwrap()
            .allow_endpoint("127.0.0.1", sieve, true)
            .unwrap()
    };
    let s = setup_with(
        FakeSieveConfig::default(),
        Some(&entry),
        Some(closed_port()),
    )
    .await;
    let custom = FilterServer::new("127.0.0.1", s.sieve.port);
    s.handle
        .set_filter_server(s.account, Some(custom))
        .await
        .unwrap();
    let filters = s.handle.filters(s.account).await.unwrap();
    assert!(filters.custom_server);
    assert!(matches!(filters.state, FiltersState::Ready(_)));
}

#[test]
fn a_custom_filter_server_is_checked_as_an_endpoint_the_person_entered() {
    let server = ConnectPolicy::server()
        .allow_endpoint("mail.example.org", 993, true)
        .unwrap();
    // Any host on a standard mail port passes the port rule; addresses are
    // vetted on connecting.
    assert!(server
        .check_managesieve(
            "sieve.example.org",
            993,
            "mail.example.org",
            993,
            4190,
            true
        )
        .is_ok());
    // 4190 and other ports only when allowed.
    assert!(server
        .check_managesieve(
            "sieve.example.org",
            4190,
            "mail.example.org",
            993,
            4190,
            true
        )
        .is_err());
    assert!(server
        .check_managesieve("", 993, "mail.example.org", 993, 4190, true)
        .is_err());
    let allowed = ConnectPolicy::server()
        .allow_endpoint("sieve.example.org", 4190, false)
        .unwrap();
    assert!(allowed
        .check_managesieve(
            "sieve.example.org",
            4190,
            "mail.example.org",
            993,
            4190,
            true
        )
        .is_ok());
    // A private address of a host without a private-network entry is refused.
    let private: std::net::IpAddr = "10.0.0.5".parse().unwrap();
    assert!(allowed
        .check_endpoint_address("sieve.example.org", 4190, private)
        .is_err());
    // The desktop allows any port, as for IMAP.
    assert!(ConnectPolicy::desktop()
        .check_managesieve(
            "sieve.example.org",
            2000,
            "mail.example.org",
            993,
            4190,
            true
        )
        .is_ok());
    // 4190 stays out of the general mail ports.
    assert!(!crate::net::STANDARD_MAIL_PORTS.contains(&4190));
}
