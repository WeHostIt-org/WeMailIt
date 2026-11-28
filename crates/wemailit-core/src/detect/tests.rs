//! Detect Settings against the engine's fake servers on 127.0.0.1, with a fixed
//! resolver for the address rules.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{
    contacted, detect, normalise, refusal, DetectSetup, DetectTimes, Detection, Finding,
    MailcowServices, Ports, MAX_ADDRESSES,
};
use crate::imap::fake::{FakeConfig, FakeServer, FakeTls, TestCert};
use crate::net::{FixedDns, Resolver};

const HOST: &str = "mail.example.test";

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

/// A port on 127.0.0.1 where nothing listens, for the whole test run: the
/// socket stays bound (never listening), so a connection is refused and no
/// other test's listener can get the port.
fn closed_port() -> u16 {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = socket.local_addr().unwrap().port();
    std::mem::forget(socket);
    port
}

fn times() -> DetectTimes {
    DetectTimes {
        lookup: Duration::from_secs(2),
        probe: Duration::from_secs(5),
        overall: Duration::from_secs(8),
    }
}

/// A setup for `ports` on 127.0.0.1 trusting `cert`, with `HOST` resolving to
/// `answer`.
fn setup(cert: Option<&TestCert>, ports: Ports, answer: &[IpAddr]) -> (DetectSetup, Arc<FixedDns>) {
    let dns = FixedDns::new();
    dns.set(HOST, answer);
    let tls = cert.map(|c| crate::tls::config_with_roots(vec![c.cert.clone()]).unwrap());
    let setup = DetectSetup::for_tests(tls, ports).with(Resolver::Fixed(dns.clone()), times());
    (setup, dns)
}

fn closed_ports() -> Ports {
    Ports {
        imap: closed_port(),
        smtp: closed_port(),
        sieve: closed_port(),
        dav: closed_port(),
    }
}

fn loopback() -> Vec<IpAddr> {
    vec![ip("127.0.0.1")]
}

/// A listener on 127.0.0.1 that runs `serve` for every connection (until the
/// test ends).
async fn raw_listener<F, Fut>(serve: F) -> u16
where
    F: Fn(tokio::net::TcpStream) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            tokio::spawn(serve(tcp));
        }
    });
    port
}

/// Accepts and never says anything.
async fn silent_listener() -> u16 {
    raw_listener(|tcp| async move {
        let _held = tcp;
        std::future::pending::<()>().await;
    })
    .await
}

/// Answers in plain text (`text`) on a port that needs TLS, then waits.
async fn plain_text_listener(text: &'static str) -> u16 {
    raw_listener(move |mut tcp| async move {
        let _ = tcp.write_all(text.as_bytes()).await;
        let mut buf = [0u8; 1024];
        while matches!(tcp.read(&mut buf).await, Ok(n) if n > 0) {
            let _ = tcp.write_all(text.as_bytes()).await;
        }
    })
    .await
}

/// Reads the start of the TLS handshake, then breaks the connection off.
async fn closing_listener() -> u16 {
    raw_listener(|mut tcp| async move {
        let mut buf = [0u8; 16];
        let _ = tcp.read(&mut buf).await;
        drop(tcp);
    })
    .await
}

struct Fakes {
    imap: FakeServer,
    smtp: crate::smtp::fake::FakeSmtpServer,
    sieve: crate::managesieve::fake::FakeSieve,
    dav: crate::dav::fake::FakeDav,
}

impl Fakes {
    async fn start(cert: &TestCert) -> Self {
        Self::start_with(cert, true).await
    }

    /// The fakes; the filter service offers `STARTTLS` only with
    /// `sieve_starttls`.
    async fn start_with(cert: &TestCert, sieve_starttls: bool) -> Self {
        let imap = FakeServer::start(FakeConfig {
            tls: FakeTls::Implicit(cert.server_config.clone()),
            ..FakeConfig::default()
        })
        .await;
        let smtp = crate::smtp::fake::FakeSmtpServer::start(crate::smtp::fake::FakeSmtpConfig {
            tls: FakeTls::StartTls(cert.server_config.clone()),
            ..crate::smtp::fake::FakeSmtpConfig::default()
        })
        .await;
        let sieve =
            crate::managesieve::fake::FakeSieve::start(crate::managesieve::fake::FakeSieveConfig {
                tls: FakeTls::StartTls(cert.server_config.clone()),
                offer_starttls: sieve_starttls,
                ..crate::managesieve::fake::FakeSieveConfig::default()
            })
            .await;
        let dav = crate::dav::fake::FakeDav::start(
            Some(cert.server_config.clone()),
            crate::dav::fake::DavState::default(),
        )
        .await;
        Self {
            imap,
            smtp,
            sieve,
            dav,
        }
    }

    fn ports(&self) -> Ports {
        Ports {
            imap: self.imap.port,
            smtp: self.smtp.port,
            sieve: self.sieve.port,
            dav: self.dav.port,
        }
    }

    /// Nothing that could carry a credential reached any fake.
    fn assert_no_credentials(&self) {
        assert!(self.imap.with(|s| s.passwords.is_empty()));
        let smtp = self.smtp.state.lock().unwrap();
        assert_eq!(smtp.logins, 0);
        assert!(!smtp.commands.iter().any(|c| c.starts_with("AUTH")));
        let sieve = self.sieve.state.lock().unwrap();
        assert!(
            !sieve
                .commands
                .iter()
                .any(|c| c.eq_ignore_ascii_case("AUTHENTICATE")),
            "{:?}",
            sieve.commands
        );
        let log = self.dav.log();
        assert!(!log.is_empty());
        assert!(log.iter().all(|l| l.authorization.is_none()));
    }

    /// As [`Fakes::assert_no_credentials`], for a run where TLS never got far
    /// enough for DAV to send a request.
    fn assert_no_credentials_besides_dav(&self) {
        assert!(self.imap.with(|s| s.passwords.is_empty()));
        assert_eq!(self.smtp.state.lock().unwrap().logins, 0);
        assert!(self.dav.log().iter().all(|l| l.authorization.is_none()));
    }
}

#[tokio::test]
async fn finds_every_mailcow_service_without_sending_credentials_and_looks_up_once() {
    let cert = TestCert::new(&[HOST]);
    let fakes = Fakes::start(&cert).await;
    let (setup, dns) = setup(Some(&cert), fakes.ports(), &loopback());
    let found = detect(&setup, " Mail.Example.Test. ", true).await.unwrap();
    assert_eq!(
        found,
        Detection::Checked(MailcowServices {
            imap: Finding::Found,
            smtp: Finding::Found,
            sieve: Finding::Found,
            dav: Finding::Found,
        })
    );
    assert_eq!(found.services().found(), 4);
    fakes.assert_no_credentials();
    // One lookup for all four connections: a later answer (rebinding) is
    // never asked for.
    assert_eq!(dns.lookups(), 1);
    // The DAV request asked the SOGo address, nothing else.
    let log = fakes.dav.log();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].method, "PROPFIND");
    assert_eq!(log[0].path, "/SOGo/dav/");
}

#[tokio::test]
async fn each_detection_looks_up_once_and_vets_the_new_answer() {
    let cert = TestCert::new(&[HOST]);
    let fakes = Fakes::start(&cert).await;
    let (setup, dns) = setup(Some(&cert), fakes.ports(), &loopback());
    assert_eq!(
        detect(&setup, HOST, true).await.unwrap().services().imap,
        Finding::Found
    );
    // The name now points at the metadata service (rebinding): the next
    // detection looks up once more, and refuses before any connection.
    dns.set(HOST, &[ip("169.254.169.254")]);
    let connections = fakes.imap.with(|s| s.connections);
    assert_eq!(
        detect(&setup, HOST, true).await.unwrap(),
        Detection::AddressNotAllowed
    );
    assert_eq!(dns.lookups(), 2);
    assert_eq!(fakes.imap.with(|s| s.connections), connections);
}

#[tokio::test]
async fn a_dav_redirect_is_never_followed_and_is_not_found() {
    for target in [
        // Another host.
        "https://elsewhere.example.test/SOGo/dav/",
        // The same host and port: still not followed (one request only).
        "/SOGo/dav/other/",
    ] {
        let cert = TestCert::new(&[HOST]);
        let fakes = Fakes::start(&cert).await;
        fakes.dav.canned(
            "PROPFIND",
            "/SOGo/dav/",
            crate::dav::fake::Canned::redirect(target),
        );
        fakes.dav.canned(
            "PROPFIND",
            "/SOGo/dav/other/",
            crate::dav::fake::Canned::status(207),
        );
        let (setup, dns) = setup(Some(&cert), fakes.ports(), &loopback());
        let found = detect(&setup, HOST, true).await.unwrap().services();
        assert_eq!(found.dav, Finding::NotOffered, "{target}");
        // Exactly the one request, to the host itself; no other name was
        // looked up.
        assert_eq!(fakes.dav.log().len(), 1, "{target}");
        assert_eq!(dns.lookups(), 1);
    }
}

#[tokio::test]
async fn reports_each_service_on_its_own() {
    let cert = TestCert::new(&[HOST]);
    let fakes = Fakes::start(&cert).await;
    let ports = Ports {
        smtp: closed_port(),
        ..fakes.ports()
    };
    // No SOGo address: 404.
    fakes.dav.canned(
        "PROPFIND",
        "/SOGo/dav/",
        crate::dav::fake::Canned::status(404),
    );
    let (setup, _) = setup(Some(&cert), ports, &loopback());
    let found = detect(&setup, HOST, true).await.unwrap().services();
    assert_eq!(found.imap, Finding::Found);
    assert_eq!(found.smtp, Finding::NotReachable);
    assert_eq!(found.sieve, Finding::Found);
    assert_eq!(found.dav, Finding::NotOffered);
    assert_eq!(found.found(), 2);
}

#[tokio::test]
async fn nothing_listening_finds_nothing() {
    let (setup, _) = setup(None, closed_ports(), &loopback());
    let found = detect(&setup, HOST, true).await.unwrap();
    assert_eq!(
        found,
        Detection::Checked(MailcowServices {
            imap: Finding::NotReachable,
            smtp: Finding::NotReachable,
            sieve: Finding::NotReachable,
            dav: Finding::NotReachable,
        })
    );
    assert_eq!(found.services().found(), 0);
}

#[tokio::test]
async fn an_untrusted_certificate_is_a_certificate_problem_never_found() {
    let cert = TestCert::new(&[HOST]);
    let fakes = Fakes::start(&cert).await;
    // Trusts another certificate only.
    let other = TestCert::new(&[HOST]);
    let (setup, _) = setup(Some(&other), fakes.ports(), &loopback());
    let found = detect(&setup, HOST, true).await.unwrap().services();
    assert_eq!(found.imap, Finding::CertificateProblem);
    assert_eq!(found.smtp, Finding::CertificateProblem);
    assert_eq!(found.sieve, Finding::CertificateProblem);
    assert_eq!(found.dav, Finding::CertificateProblem);
    fakes.assert_no_credentials_besides_dav();
}

#[tokio::test]
async fn plain_text_on_a_tls_port_is_not_encrypted_never_a_certificate_problem() {
    let cert = TestCert::new(&[HOST]);
    let ports = Ports {
        imap: plain_text_listener("* OK [CAPABILITY IMAP4rev1] plain IMAP\r\n").await,
        dav: plain_text_listener("HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n").await,
        ..closed_ports()
    };
    let (setup, _) = setup(Some(&cert), ports, &loopback());
    let found = detect(&setup, HOST, true).await.unwrap().services();
    assert_eq!(found.imap, Finding::NotEncrypted);
    assert_eq!(found.dav, Finding::NotEncrypted);
}

#[tokio::test]
async fn a_handshake_broken_off_is_a_tls_failure_never_a_certificate_problem() {
    let cert = TestCert::new(&[HOST]);
    let port = closing_listener().await;
    let ports = Ports {
        imap: port,
        dav: port,
        ..closed_ports()
    };
    let (setup, _) = setup(Some(&cert), ports, &loopback());
    let found = detect(&setup, HOST, true).await.unwrap().services();
    assert_eq!(found.imap, Finding::TlsFailed);
    assert_eq!(found.dav, Finding::TlsFailed);
}

#[tokio::test]
async fn a_trust_store_that_cannot_be_loaded_is_said_so() {
    let cert = TestCert::new(&[HOST]);
    let fakes = Fakes::start(&cert).await;
    let (setup, _) = setup(Some(&cert), fakes.ports(), &loopback());
    let setup = setup.with_tls_source(crate::tls::TlsSource::Unavailable);
    let found = detect(&setup, HOST, true).await.unwrap().services();
    assert_eq!(
        found,
        MailcowServices {
            imap: Finding::TrustStoreUnavailable,
            smtp: Finding::TrustStoreUnavailable,
            sieve: Finding::TrustStoreUnavailable,
            dav: Finding::TrustStoreUnavailable,
        }
    );
    fakes.assert_no_credentials_besides_dav();
}

#[tokio::test]
async fn smtp_and_sieve_without_starttls_are_not_offered() {
    let cert = TestCert::new(&[HOST]);
    let smtp = crate::smtp::fake::FakeSmtpServer::start(crate::smtp::fake::FakeSmtpConfig {
        tls: FakeTls::StartTls(cert.server_config.clone()),
        advertise_starttls: false,
        ..crate::smtp::fake::FakeSmtpConfig::default()
    })
    .await;
    let fakes = Fakes::start_with(&cert, false).await;
    let ports = Ports {
        smtp: smtp.port,
        ..fakes.ports()
    };
    let (setup, _) = setup(Some(&cert), ports, &loopback());
    let found = detect(&setup, HOST, true).await.unwrap().services();
    assert_eq!(found.smtp, Finding::NotOffered);
    assert_eq!(found.sieve, Finding::NotOffered);
    assert_eq!(smtp.state.lock().unwrap().logins, 0);
    assert!(!fakes
        .sieve
        .state
        .lock()
        .unwrap()
        .commands
        .iter()
        .any(|c| c == "AUTHENTICATE"));
}

#[tokio::test]
async fn a_slow_goodbye_does_not_change_what_was_found() {
    let cert = TestCert::new(&[HOST]);
    let fakes = Fakes::start(&cert).await;
    // The filter service answers LOGOUT only after 30 seconds.
    fakes.sieve.state.lock().unwrap().stall = Some(("LOGOUT".into(), Duration::from_secs(30)));
    let (setup, _) = setup(Some(&cert), fakes.ports(), &loopback());
    let started = std::time::Instant::now();
    let found = detect(&setup, HOST, true).await.unwrap().services();
    assert_eq!(found.sieve, Finding::Found);
    assert_eq!(found.found(), 4);
    // The goodbye's own two seconds, not the probe's limit.
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn servers_that_never_answer_run_out_of_time_within_the_overall_limit() {
    // Every service accepts connections and says nothing: IMAP and DAV get
    // no TLS answer, SMTP and ManageSieve no greeting.
    let port = silent_listener().await;
    let ports = Ports {
        imap: port,
        smtp: port,
        sieve: port,
        dav: port,
    };
    let dns = FixedDns::new();
    dns.set(HOST, &loopback());
    // The overall limit is shorter than a probe's: it wins.
    let short = DetectTimes {
        lookup: Duration::from_secs(2),
        probe: Duration::from_secs(10),
        overall: Duration::from_secs(1),
    };
    let setup = DetectSetup::for_tests(None, ports).with(Resolver::Fixed(dns), short);
    let started = tokio::time::Instant::now();
    let found = detect(&setup, HOST, true).await.unwrap().services();
    assert_eq!(
        found,
        MailcowServices {
            imap: Finding::NotReachable,
            smtp: Finding::NotReachable,
            sieve: Finding::NotReachable,
            dav: Finding::NotReachable,
        }
    );
    let took = started.elapsed();
    assert!(took >= Duration::from_secs(1), "{took:?}");
    assert!(took < Duration::from_secs(10), "{took:?}");
}

#[tokio::test(start_paused = true)]
async fn a_slow_or_unknown_name_is_not_found() {
    let (setup_, dns) = setup(None, closed_ports(), &loopback());
    assert_eq!(
        detect(&setup_, "other.example.test", true).await.unwrap(),
        Detection::NameNotFound
    );
    dns.set(HOST, &[]);
    assert_eq!(
        detect(&setup_, HOST, true).await.unwrap(),
        Detection::NameNotFound
    );
    dns.set(HOST, &loopback());
    dns.set_delay(Duration::from_secs(3));
    let started = tokio::time::Instant::now();
    assert_eq!(
        detect(&setup_, HOST, true).await.unwrap(),
        Detection::NameNotFound
    );
    // The lookup's own limit (two seconds here), not the slow answer.
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn names_resolving_to_refused_addresses_are_refused_before_any_connection() {
    let many: Vec<IpAddr> = (1..=u8::try_from(MAX_ADDRESSES + 1).unwrap())
        .map(|n| IpAddr::from([8, 8, 4, n]))
        .collect();
    for (answer, private_network, expected) in [
        // A metadata address among public ones: all or nothing.
        (
            vec![ip("8.8.8.8"), ip("169.254.169.254")],
            true,
            Detection::AddressNotAllowed,
        ),
        (
            vec![ip("fd00:ec2::254")],
            true,
            Detection::AddressNotAllowed,
        ),
        (vec![ip("169.254.10.1")], true, Detection::AddressNotAllowed),
        (vec![ip("fe80::1")], true, Detection::AddressNotAllowed),
        (vec![ip("100.64.0.1")], true, Detection::AddressNotAllowed),
        (vec![ip("192.0.2.1")], true, Detection::AddressNotAllowed),
        (
            vec![ip("::ffff:169.254.169.254")],
            true,
            Detection::AddressNotAllowed,
        ),
        // The local-use NAT64 form of a link-local host is never contacted
        // either (its loopback form: the production rules below).
        (
            vec![ip("64:ff9b:1::a9fe:1")],
            true,
            Detection::AddressNotAllowed,
        ),
        // Private: only when the administrator says so; a mix of public and
        // private is refused as a whole without it.
        (vec![ip("10.0.0.5")], false, Detection::PrivateNetworkNeeded),
        (
            vec![ip("8.8.8.8"), ip("192.168.1.2")],
            false,
            Detection::PrivateNetworkNeeded,
        ),
        (vec![ip("fd12::5")], false, Detection::PrivateNetworkNeeded),
        // Never allowed wins over private.
        (
            vec![ip("10.0.0.5"), ip("169.254.169.254")],
            false,
            Detection::AddressNotAllowed,
        ),
        // Too many addresses: refused before vetting them.
        (many, true, Detection::TooManyAddresses),
    ] {
        // The ports are closed: a connection attempt would show as checked.
        let (setup, _) = setup(None, closed_ports(), &answer);
        assert_eq!(
            detect(&setup, HOST, private_network).await.unwrap(),
            expected,
            "{answer:?} {private_network}"
        );
    }
}

#[tokio::test]
async fn the_connect_policy_refusing_is_its_own_outcome() {
    // Loopback passes the address rule of the test listeners, but the policy
    // allows it only for a stated private network.
    let (setup, _) = setup(None, closed_ports(), &loopback());
    assert_eq!(
        detect(&setup, HOST, false).await.unwrap(),
        Detection::NotAllowedByPolicy
    );
}

#[tokio::test]
async fn only_the_first_address_of_each_family_is_contacted() {
    let cert = TestCert::new(&[HOST]);
    let fakes = Fakes::start(&cert).await;
    // The fakes listen on 127.0.0.1 only. The name resolves to 127.0.0.2
    // first: the second IPv4 address is never tried, so nothing is found.
    let (setup, _) = setup(
        Some(&cert),
        fakes.ports(),
        &[ip("127.0.0.2"), ip("127.0.0.1")],
    );
    let found = detect(&setup, HOST, true).await.unwrap().services();
    assert_eq!(found.found(), 0, "{found:?}");
    assert_eq!(fakes.imap.with(|s| s.connections), 0);
    // In resolver order, the first address and the first of the other
    // family; never more than two.
    let (a, b, c, d) = (
        ip("192.0.2.1"),
        ip("192.0.2.2"),
        ip("2001:db8::1"),
        ip("2001:db8::2"),
    );
    assert_eq!(contacted(&[a, b, c, d]), [a, c]);
    assert_eq!(contacted(&[c, a, d, b]), [c, a]);
    assert_eq!(contacted(&[a, b]), [a]);
    assert_eq!(contacted(&[]), Vec::<IpAddr>::new());
}

#[tokio::test]
async fn the_production_rules_refuse_loopback_and_every_local_address_literal() {
    // The production setup (no test listeners): IP addresses typed as the
    // host need no lookup and are refused before any connection.
    let production = DetectSetup::default();
    for (host, private_network, expected) in [
        ("127.0.0.1", true, Detection::AddressNotAllowed),
        ("::1", true, Detection::AddressNotAllowed),
        ("[::1]", true, Detection::AddressNotAllowed),
        ("0.0.0.0", true, Detection::AddressNotAllowed),
        ("169.254.169.254", true, Detection::AddressNotAllowed),
        ("169.254.0.7", true, Detection::AddressNotAllowed),
        ("100.100.100.200", true, Detection::AddressNotAllowed),
        ("::ffff:127.0.0.1", true, Detection::AddressNotAllowed),
        ("64:ff9b::a9fe:a9fe", true, Detection::AddressNotAllowed),
        ("64:ff9b:1::7f00:1", true, Detection::AddressNotAllowed),
        ("224.0.0.1", true, Detection::AddressNotAllowed),
        ("10.1.2.3", false, Detection::PrivateNetworkNeeded),
        ("172.16.0.9", false, Detection::PrivateNetworkNeeded),
        ("192.168.0.10", false, Detection::PrivateNetworkNeeded),
    ] {
        assert_eq!(
            detect(&production, host, private_network).await.unwrap(),
            expected,
            "{host}"
        );
    }
    assert!(!production.loopback_allowed());
    assert_eq!(production.ports(), Ports::MAILCOW);
    assert_eq!(production.times(), DetectTimes::default());
}

#[test]
fn the_address_rule() {
    assert_eq!(refusal(ip("8.8.8.8"), false, false), None);
    assert_eq!(refusal(ip("2001:4860::8888"), false, false), None);
    assert_eq!(refusal(ip("10.0.0.1"), true, false), None);
    assert_eq!(
        refusal(ip("10.0.0.1"), false, false),
        Some(Detection::PrivateNetworkNeeded)
    );
    // Loopback is never private, whatever the administrator says.
    assert_eq!(
        refusal(ip("127.0.0.1"), true, false),
        Some(Detection::AddressNotAllowed)
    );
    assert_eq!(refusal(ip("127.0.0.1"), true, true), None);
    assert_eq!(
        refusal(ip("169.254.169.254"), true, true),
        Some(Detection::AddressNotAllowed)
    );
}

#[tokio::test]
async fn host_names_that_are_not_names_are_refused() {
    let production = DetectSetup::default();
    for bad in [
        "",
        " ",
        "https://mail.example.com",
        "mail.example.com/x",
        "a b",
        "127.1",
        "0x7f",
        "0x7f.0x1",
        "2130706433",
        "-x.example",
    ] {
        assert!(detect(&production, bad, false).await.is_err(), "{bad:?}");
    }
    // As the server's own host rule: canonical IP addresses, lower case.
    assert_eq!(normalise("[2001:0DB8::1]").as_deref(), Some("2001:db8::1"));
    assert_eq!(normalise("::ffff:10.0.0.1").as_deref(), Some("10.0.0.1"));
    assert_eq!(
        normalise("Mail.Example.COM.").as_deref(),
        Some("mail.example.com")
    );
    assert_eq!(
        normalise("deadbeef.example").as_deref(),
        Some("deadbeef.example")
    );
}

#[tokio::test]
async fn a_dropped_detection_closes_every_connection() {
    // A detection dropped while it waits (the caller went away) leaves no
    // connection open: the silent listener sees each one end.
    let open = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = open.clone();
    let port = raw_listener(move |mut tcp| {
        let open = counter.clone();
        async move {
            open.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut buf = [0u8; 1024];
            while matches!(tcp.read(&mut buf).await, Ok(n) if n > 0) {}
            open.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        }
    })
    .await;
    let ports = Ports {
        imap: port,
        smtp: port,
        sieve: port,
        dav: port,
    };
    let (setup, _) = setup(None, ports, &loopback());
    let running = detect(&setup, HOST, true);
    // Cancelled once the connections are made.
    let wait_open = async {
        while open.load(std::sync::atomic::Ordering::SeqCst) < 4 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::select! {
        _ = running => panic!("the silent listener never answers"),
        () = wait_open => {}
    }
    // `running` is dropped here.
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        while open.load(std::sync::atomic::Ordering::SeqCst) > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(closed.is_ok(), "connections left open");
}
