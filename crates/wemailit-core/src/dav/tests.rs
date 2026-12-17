//! DAV tests: the XML reader, addresses and the connect policy's DAV rule
//! on their own; discovery and sync through the engine against the fake DAV
//! server ([`super::fake`]) on `127.0.0.1` with a test certificate; the
//! stored copy and its clean-up. Nothing leaves `127.0.0.1`.

use std::time::Duration;

use super::client::{DavConnector, Endpoint};
use super::fake::{Canned, DavState, FakeDav, WellKnown, CALENDAR_HOME, PASSWORD, PRINCIPAL, USER};
use super::xml::{self, Ns, XmlProblem};
use super::{
    is_inside, path_key, DavDiscovery, DavKind, DavStorageLimit, DavSync, DavSyncMethod, DavTimes,
    DavTried, DavTriedReason, DavUnavailable, MAX_ITEM_BYTES, MAX_SMALL_BYTES,
};
use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
use crate::engine::{Engine, Scope};
use crate::error::ErrorCode;
use crate::imap::fake::{FakeConfig, FakeServer, TestCert};
use crate::imap::session::Connector;
use crate::model::{Account, DavCollectionId, Paging};
use crate::net::{ConnectPolicy, Dialer};
use crate::owner::OwnerId;
use crate::secret::{Secret, SecretKey, SecretKind};
use crate::store::{Cap, DavCaps, ItemsStored};
use crate::tls::{config_with_roots, TlsSource};
use crate::OwnerHandle;

// ------------------------------------------------------------------- XML

const MULTISTATUS_DEFAULT_NS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<multistatus xmlns="DAV:" xmlns:x="http://calendarserver.org/ns/">
  <response>
    <href>/a/</href>
    <propstat><prop><x:getctag>c1</x:getctag><displayname>A &amp; B &#233;</displayname></prop>
    <status>HTTP/1.1 200 OK</status></propstat>
    <propstat><prop><getetag/></prop><status>HTTP/1.1 404 Not Found</status></propstat>
  </response>
  <sync-token>tok</sync-token>
</multistatus>"#;

#[test]
fn xml_matches_namespaces_whatever_the_prefixes() {
    let m = xml::multistatus(MULTISTATUS_DEFAULT_NS.as_bytes()).unwrap();
    assert_eq!(m.sync_token.as_deref(), Some("tok"));
    let entry = &m.responses[0];
    assert_eq!(entry.hrefs, ["/a/"]);
    assert_eq!(
        entry.prop(Ns::CalServer, "getctag").unwrap().trimmed(),
        "c1"
    );
    assert_eq!(
        entry.prop(Ns::Dav, "displayname").unwrap().trimmed(),
        "A & B \u{e9}"
    );
    // A property only in a 404 propstat is not there.
    assert!(entry.prop(Ns::Dav, "getetag").is_none());
    // The same name in another namespace is not the DAV one.
    let other = r#"<m:multistatus xmlns:m="urn:other"><m:response/></m:multistatus>"#;
    assert_eq!(
        xml::multistatus(other.as_bytes()),
        Err(XmlProblem::NotMultistatus)
    );
}

#[test]
fn xml_refuses_dtds_entities_and_deep_or_odd_documents() {
    let laughs = r#"<?xml version="1.0"?>
<!DOCTYPE lolz [<!ENTITY lol "lol"><!ENTITY lol2 "&lol;&lol;&lol;&lol;">]>
<D:multistatus xmlns:D="DAV:"><D:response><D:href>&lol2;</D:href></D:response></D:multistatus>"#;
    assert_eq!(xml::parse(laughs.as_bytes()), Err(XmlProblem::Doctype));
    let external = r#"<!DOCTYPE x SYSTEM "file:///etc/passwd"><x/>"#;
    assert_eq!(xml::parse(external.as_bytes()), Err(XmlProblem::Doctype));
    let entity = r#"<D:multistatus xmlns:D="DAV:"><D:href>&secret;</D:href></D:multistatus>"#;
    assert_eq!(xml::parse(entity.as_bytes()), Err(XmlProblem::Entity));
    let deep = format!(
        "{}{}",
        "<a>".repeat(xml::MAX_DEPTH + 1),
        "</a>".repeat(xml::MAX_DEPTH + 1)
    );
    assert_eq!(xml::parse(deep.as_bytes()), Err(XmlProblem::TooDeep));
    let latin1 = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><a/>";
    assert_eq!(xml::parse(latin1), Err(XmlProblem::Encoding));
    assert_eq!(xml::parse(b"\xff\xfe<a/>"), Err(XmlProblem::Encoding));
    assert_eq!(xml::parse(b"  "), Err(XmlProblem::Empty));
    assert_eq!(xml::parse(b"<a><b></a>"), Err(XmlProblem::Malformed));
    assert_eq!(xml::parse(b"<a/><b/>"), Err(XmlProblem::Malformed));
    assert_eq!(
        xml::parse(b"<html><body>Not here</body></html>").map(|r| r.is(Ns::Dav, "multistatus")),
        Ok(false)
    );
    // Refused problems never quote the document.
    for problem in [
        XmlProblem::Doctype,
        XmlProblem::Entity,
        XmlProblem::Malformed,
    ] {
        assert!(!problem.describe().contains("lol"));
    }
}

#[test]
fn xml_keeps_item_data_byte_for_byte() {
    let ical =
        "BEGIN:VCALENDAR\r\nSUMMARY:Tom & Jerry <3 caf\u{e9}\r\n  folded\r\nEND:VCALENDAR\r\n";
    let doc = format!(
        "<D:multistatus xmlns:D=\"DAV:\" xmlns:C=\"urn:ietf:params:xml:ns:caldav\"><D:response>\
         <D:href>/c/x.ics</D:href><D:propstat><D:prop><C:calendar-data>{}</C:calendar-data>\
         </D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response></D:multistatus>",
        xml::escape(ical)
    );
    let m = xml::multistatus(doc.as_bytes()).unwrap();
    assert_eq!(
        m.responses[0]
            .prop(Ns::CalDav, "calendar-data")
            .unwrap()
            .text,
        ical
    );
    // CDATA too.
    let doc = format!(
        "<D:multistatus xmlns:D=\"DAV:\" xmlns:C=\"urn:ietf:params:xml:ns:caldav\"><D:response>\
         <D:href>/c/x.ics</D:href><D:propstat><D:prop><C:calendar-data><![CDATA[{ical}]]>\
         </C:calendar-data></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat>\
         </D:response></D:multistatus>"
    );
    let m = xml::multistatus(doc.as_bytes()).unwrap();
    assert!(m.responses[0]
        .prop(Ns::CalDav, "calendar-data")
        .unwrap()
        .text
        .starts_with(ical));
}

/// XML has no U+0000: a raw one becomes U+FFFD (the store cannot keep it,
/// `crate::nul_text`), and `&#0;` is refused.
#[test]
fn xml_replaces_a_raw_nul_and_refuses_a_nul_reference() {
    let root = xml::parse(b"<a x=\"1\0\">b\0c</a>").unwrap();
    assert_eq!(root.text, "b\u{FFFD}c");
    assert_eq!(root.attrs, [("x".to_owned(), "1\u{FFFD}".to_owned())]);
    assert_eq!(xml::parse(b"<a>&#0;</a>"), Err(XmlProblem::Malformed));
}

#[test]
fn request_bodies_escape_what_they_carry() {
    let body = String::from_utf8(xml::sync_collection("a<b>&\"c")).unwrap();
    assert!(body.contains("a&lt;b&gt;&amp;"), "{body}");
    assert!(xml::parse(body.as_bytes()).is_ok());
    let body =
        String::from_utf8(xml::multiget(DavKind::Contacts, &["/x/<y>.vcf".to_owned()])).unwrap();
    assert!(body.contains("addressbook-multiget"), "{body}");
    assert!(xml::parse(body.as_bytes()).is_ok());
    assert_eq!(xml::ical_utc(0), "19700101T000000Z");
    assert_eq!(xml::ical_utc(1_700_000_000), "20231114T221320Z");
}

// --------------------------------------------------------------- addresses

#[test]
fn paths_compare_by_key_and_stay_inside_their_parent() {
    assert_eq!(path_key("/a%7euser/%2f/%41"), "/a~user/%2F/A");
    assert!(is_inside("/home/cal/", "/home/"));
    assert!(is_inside("/home/cal", "/home"));
    assert!(!is_inside("/home/", "/home/"));
    assert!(!is_inside("/homework/", "/home/"));
    assert!(!is_inside("/other/", "/home/"));
}

fn mailcow(host: &str) -> AccountConfig {
    let mut config = AccountConfig::mailcow("Ada", USER, host);
    config.imap = ServerEndpoint::new(host, 993, TransportSecurity::Tls);
    config
}

#[test]
fn hrefs_resolve_only_to_the_mail_host_over_https() {
    let endpoint = Endpoint::for_account(&mailcow("mail.example.org"), 443).unwrap();
    let base = endpoint.url("/SOGo/dav/").unwrap();
    assert_eq!(base.as_str(), "https://mail.example.org/SOGo/dav/");
    let ok = |href: &str| endpoint.resolve(&base, href).map(|u| u.path().to_owned());
    assert_eq!(ok("ada/").as_deref(), Some("/SOGo/dav/ada/"));
    assert_eq!(ok("/x/y/").as_deref(), Some("/x/y/"));
    assert_eq!(
        ok("https://MAIL.example.org:443/x/").as_deref(),
        Some("/x/")
    );
    for refused in [
        "https://evil.example/x/",
        "//evil.example/x/",
        "http://mail.example.org/x/",
        "https://mail.example.org:8443/x/",
        "https://ada:pw@mail.example.org/x/",
        "https://mail.example.org.evil.example/x/",
        "/x/?q=1",
        "file:///etc/passwd",
        "",
    ] {
        assert_eq!(ok(refused), None, "{refused}");
    }
    assert_eq!(ok(&format!("/{}", "a".repeat(5000))), None);
    // A host that is not one.
    assert!(Endpoint::for_account(&mailcow("evil.example/x"), 443).is_err());
    assert!(Endpoint::for_account(&mailcow("a@b"), 443).is_err());
}

#[test]
fn the_dav_rule_allows_only_the_mail_host_on_the_dav_port() {
    for policy in [ConnectPolicy::server(), ConnectPolicy::desktop()] {
        let check = |host: &str, port: u16| policy.check_dav(host, port, "mail.example.org", 993);
        assert!(check("mail.example.org", 443).is_ok());
        assert!(check("MAIL.example.org.", 443).is_ok());
        for (host, port) in [
            ("mail.example.org", 8443),
            ("mail.example.org", 80),
            ("mail.example.org", 993),
            ("mail.example.org", 0),
            ("other.example.org", 443),
            ("example.org", 443),
            ("", 443),
        ] {
            assert!(
                matches!(check(host, port), Err(crate::Error::PolicyDenied(_))),
                "{host}:{port}"
            );
        }
    }
    // 443 is never a mail port of its own.
    assert!(!crate::net::STANDARD_MAIL_PORTS.contains(&443));
    // The IMAP endpoint must itself be allowed (the server policy refuses a
    // non-mail port unless the administrator allows it).
    assert!(ConnectPolicy::server()
        .check_dav("mail.example.org", 443, "mail.example.org", 8993)
        .is_err());
}

/// The rule's port is its own: a caller asking on another port is refused
/// unless a test build's dialer was given that port.
#[tokio::test]
async fn a_port_other_than_443_is_refused_without_the_test_hook() {
    let dialer = Dialer::new(ConnectPolicy::desktop());
    for port in [8443, 80, 993, 4190] {
        assert!(
            matches!(
                dialer.check_dav("127.0.0.1", port, "127.0.0.1", 993),
                Err(crate::Error::PolicyDenied(_))
            ),
            "{port}"
        );
    }
    assert!(dialer.check_dav("127.0.0.1", 443, "127.0.0.1", 993).is_ok());
    // The hook moves the port for that dialer only.
    let hooked = dialer.clone().with_dav_test_port(8443);
    assert!(hooked
        .check_dav("127.0.0.1", 8443, "127.0.0.1", 993)
        .is_ok());
    assert!(hooked
        .check_dav("127.0.0.1", 443, "127.0.0.1", 993)
        .is_err());
    assert!(dialer
        .check_dav("127.0.0.1", 8443, "127.0.0.1", 993)
        .is_err());

    // Through the engine: a connector that asks on a test port without the
    // hook connects nowhere.
    let cert = TestCert::new(&["127.0.0.1"]);
    let dav = FakeDav::start(Some(cert.server_config.clone()), DavState::default()).await;
    let imap = FakeServer::start(FakeConfig {
        user: USER.into(),
        password: PASSWORD.into(),
        ..FakeConfig::default()
    })
    .await;
    let connector = DavConnector::new(Dialer::new(ConnectPolicy::desktop()))
        .with_tls(TlsSource::Fixed(
            config_with_roots(vec![cert.cert.clone()]).unwrap(),
        ))
        .with_port_unchecked(dav.port)
        .with_times(quick());
    let scope = Engine::with_dav(Connector::for_tests(TlsSource::Platform, true), connector);
    let handle = scope.for_owner(OwnerId::local());
    let mut config = AccountConfig::mailcow("Ada", USER, "127.0.0.1");
    config.imap = ServerEndpoint::new("127.0.0.1", imap.port, TransportSecurity::None);
    config.smtp = ServerEndpoint::new("127.0.0.1", 2525, TransportSecurity::None);
    let account = handle
        .add_account(config, Secret::from(PASSWORD))
        .await
        .unwrap();
    assert_eq!(
        handle
            .discover_dav(account.id, DavKind::Calendar)
            .await
            .unwrap(),
        DavDiscovery::Unavailable {
            reason: DavUnavailable::NotAllowed
        }
    );
    assert_eq!(dav.with(|s| s.connections), 0);
}

// --------------------------------------------------------------- the fake

struct Env {
    imap: FakeServer,
    dav: FakeDav,
    scope: Scope,
    handle: OwnerHandle,
    account: Account,
}

fn quick() -> DavTimes {
    DavTimes {
        connect: Duration::from_secs(5),
        head: Duration::from_secs(5),
        idle: Duration::from_secs(5),
        request: Duration::from_secs(10),
        discovery: Duration::from_secs(20),
        sync: Duration::from_secs(30),
    }
}

/// An engine with one account on the IMAP fake, its DAV service the DAV
/// fake (on `127.0.0.1`, trusted through `cert`).
async fn env_with(
    state: DavState,
    server_cert: &TestCert,
    trusted: &TestCert,
    tls: bool,
    policy: ConnectPolicy,
    times: DavTimes,
) -> Env {
    let imap = FakeServer::start(FakeConfig {
        user: USER.into(),
        password: PASSWORD.into(),
        ..FakeConfig::default()
    })
    .await;
    let dav = FakeDav::start(tls.then(|| server_cert.server_config.clone()), state).await;
    let connector = DavConnector::new(Dialer::new(policy))
        .with_tls(TlsSource::Fixed(
            config_with_roots(vec![trusted.cert.clone()]).unwrap(),
        ))
        .with_port(dav.port)
        .with_times(times);
    let scope = Engine::with_dav(Connector::for_tests(TlsSource::Platform, true), connector);
    let handle = scope.for_owner(OwnerId::local());
    let mut config = AccountConfig::mailcow("Ada", USER, "127.0.0.1");
    config.imap = ServerEndpoint::new("127.0.0.1", imap.port, TransportSecurity::None);
    config.smtp = ServerEndpoint::new("127.0.0.1", 2525, TransportSecurity::None);
    let account = handle
        .add_account(config, Secret::from(PASSWORD))
        .await
        .unwrap();
    Env {
        imap,
        dav,
        scope,
        handle,
        account,
    }
}

async fn env(state: DavState) -> Env {
    let cert = TestCert::new(&["127.0.0.1"]);
    env_with(state, &cert, &cert, true, ConnectPolicy::desktop(), quick()).await
}

async fn env_times(state: DavState, times: DavTimes) -> Env {
    let cert = TestCert::new(&["127.0.0.1"]);
    env_with(state, &cert, &cert, true, ConnectPolicy::desktop(), times).await
}

impl Env {
    async fn discover(&self, kind: DavKind) -> DavDiscovery {
        self.handle
            .discover_dav(self.account.id, kind)
            .await
            .unwrap()
    }

    /// Discovers the calendars and returns the one at `path`.
    async fn calendar(&self, path: &str) -> DavCollectionId {
        let DavDiscovery::Found { collections, .. } = self.discover(DavKind::Calendar).await else {
            panic!("no calendars");
        };
        collections.iter().find(|c| c.href == path).unwrap().id
    }

    async fn sync(&self, id: DavCollectionId) -> super::DavSyncReport {
        match self.handle.sync_dav_collection(id).await.unwrap() {
            DavSync::Synced(report) => report,
            other => panic!("not synced: {other:?}"),
        }
    }

    /// The stored items: href → raw bytes.
    async fn items(&self, id: DavCollectionId) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        let mut offset = 0;
        loop {
            let page = self
                .handle
                .dav_items(id, Paging { offset, limit: 100 })
                .await
                .unwrap();
            if page.is_empty() {
                break;
            }
            offset += u32::try_from(page.len()).unwrap();
            out.extend(page.into_iter().map(|i| (i.href, i.raw)));
        }
        out.sort();
        out
    }

    fn base(&self) -> String {
        format!("https://127.0.0.1:{}", self.dav.port)
    }
}

fn basic() -> String {
    use base64::Engine as _;
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{USER}:{PASSWORD}"))
    )
}

// --------------------------------------------------------------- discovery

#[tokio::test]
async fn discovery_follows_the_well_known_redirect_to_sogo() {
    let env = env(DavState::default()).await;
    let work = env
        .dav
        .add_collection(DavKind::Calendar, "work", "Work & play");
    env.dav
        .add_collection(DavKind::Contacts, "personal", "Personal");
    let found = env.discover(DavKind::Calendar).await;
    let DavDiscovery::Found {
        collections,
        skipped,
    } = found
    else {
        panic!("{found:?}");
    };
    assert_eq!(skipped, 0);
    assert_eq!(collections.len(), 1);
    let c = &collections[0];
    assert_eq!(c.href, work);
    assert_eq!(c.kind, DavKind::Calendar);
    assert_eq!(c.display_name.as_deref(), Some("Work & play"));
    assert_eq!(c.color.as_deref(), Some("#3366cc"));
    assert_eq!(c.components, ["VEVENT", "VTODO"]);
    assert!(!c.read_only);
    assert!(c.shown);
    assert_eq!(c.last_synced_at, None);

    let log = env.dav.log();
    let asked: Vec<(&str, &str)> = log
        .iter()
        .map(|l| (l.method.as_str(), l.path.as_str()))
        .collect();
    assert_eq!(
        asked,
        [
            ("PROPFIND", "/.well-known/caldav"),
            ("PROPFIND", "/SOGo/dav/"),
            ("PROPFIND", PRINCIPAL),
            ("PROPFIND", CALENDAR_HOME),
        ]
    );
    assert!(log
        .iter()
        .all(|l| l.authorization.as_deref() == Some(basic().as_str())));
    assert_eq!(log[3].depth.as_deref(), Some("1"));
    // One connection for all of it (keep-alive).
    assert_eq!(env.dav.with(|s| s.connections), 1);

    // Contacts the same way, stored apart.
    let DavDiscovery::Found { collections, .. } = env.discover(DavKind::Contacts).await else {
        panic!("no contacts");
    };
    assert_eq!(collections.len(), 1);
    assert_eq!(collections[0].components, Vec::<String>::new());
    let stored = env
        .handle
        .dav_collections(env.account.id, DavKind::Calendar)
        .await
        .unwrap();
    assert_eq!(stored.len(), 1);
}

#[tokio::test]
async fn discovery_falls_back_to_the_sogo_root() {
    let env = env(DavState {
        well_known: WellKnown::NotFound,
        ..DavState::default()
    })
    .await;
    env.dav
        .add_collection(DavKind::Calendar, "personal", "Personal");
    let found = env.discover(DavKind::Calendar).await;
    assert!(
        matches!(&found, DavDiscovery::Found { collections, .. } if collections.len() == 1),
        "{found:?}"
    );
    let paths: Vec<String> = env.dav.log().into_iter().map(|l| l.path).collect();
    assert_eq!(paths[..2], ["/.well-known/caldav", "/SOGo/dav/"]);

    // A well-known address that answers itself needs no fallback.
    env.dav.with(|s| {
        s.well_known = WellKnown::Root;
        s.sogo = false;
    });
    env.dav.clear_log();
    let found = env.discover(DavKind::Calendar).await;
    assert!(matches!(&found, DavDiscovery::Found { .. }), "{found:?}");
    assert!(env.dav.log().iter().all(|l| l.path != "/SOGo/dav/"));
}

#[tokio::test]
async fn no_service_is_none_found_with_the_addresses_tried() {
    let env = env(DavState {
        well_known: WellKnown::NotFound,
        sogo: false,
        ..DavState::default()
    })
    .await;
    let found = env.discover(DavKind::Contacts).await;
    assert_eq!(
        found,
        DavDiscovery::NoneFound {
            tried: vec![
                DavTried {
                    url: format!("{}/.well-known/carddav", env.base()),
                    reason: DavTriedReason::NotFound,
                },
                DavTried {
                    url: format!("{}/SOGo/dav/", env.base()),
                    reason: DavTriedReason::NotFound,
                },
            ]
        }
    );
    // A web page where the service was expected is "not DAV".
    env.dav.canned(
        "PROPFIND",
        "/.well-known/carddav",
        Canned::xml(200, "<html><body>Welcome</body></html>"),
    );
    let DavDiscovery::NoneFound { tried } = env.discover(DavKind::Contacts).await else {
        panic!("found");
    };
    assert_eq!(tried[0].reason, DavTriedReason::NotDav);
}

#[tokio::test]
async fn a_refused_sign_in_is_an_outcome_and_keeps_the_password() {
    let env = env(DavState {
        password: "another password".into(),
        ..DavState::default()
    })
    .await;
    assert_eq!(
        env.discover(DavKind::Calendar).await,
        DavDiscovery::SignInRefused
    );
    // Both addresses refused it; nothing more was asked.
    let paths: Vec<String> = env.dav.log().into_iter().map(|l| l.path).collect();
    assert_eq!(paths, ["/.well-known/caldav", "/SOGo/dav/"]);
    // The mail password is still saved: mail may work with it.
    let key = SecretKey::new(OwnerId::local(), env.account.id, SecretKind::ImapPassword);
    assert!(env.scope.secrets_for_tests().get(&key).unwrap().is_some());

    // A refusal at the well-known address alone: SOGo's root is still
    // tried, and its collections found.
    env.dav.with(|s| s.password = PASSWORD.into());
    env.dav.add_collection(DavKind::Calendar, "work", "Work");
    for status in [401, 403] {
        env.dav
            .canned("PROPFIND", "/.well-known/caldav", Canned::status(status));
        let found = env.discover(DavKind::Calendar).await;
        assert!(
            matches!(&found, DavDiscovery::Found { collections, .. } if collections.len() == 1),
            "{status}: {found:?}"
        );
    }
    // Refused there and nothing at the root: the refusal is the outcome.
    env.dav
        .canned("PROPFIND", "/SOGo/dav/", Canned::status(404));
    assert_eq!(
        env.discover(DavKind::Calendar).await,
        DavDiscovery::SignInRefused
    );
}

/// A redirect to another host, port or scheme is not followed: nothing
/// connects there, so the password never goes there.
#[tokio::test]
async fn redirects_elsewhere_are_refused_without_credentials() {
    let cert = TestCert::new(&["127.0.0.1", "localhost"]);
    let other = FakeDav::start(Some(cert.server_config.clone()), DavState::default()).await;
    for location in [
        format!("https://localhost:{}/SOGo/dav/", other.port),
        format!("https://127.0.0.1:{}/SOGo/dav/", other.port),
        "http://127.0.0.1:{port}/SOGo/dav/".to_owned(),
        "https://ada:pw@127.0.0.1:{port}/SOGo/dav/".to_owned(),
        "https://evil.example/SOGo/dav/".to_owned(),
    ] {
        let env = env_with(
            DavState {
                well_known: WellKnown::Redirect(location.clone()),
                sogo: false,
                ..DavState::default()
            },
            &cert,
            &cert,
            true,
            ConnectPolicy::desktop(),
            quick(),
        )
        .await;
        let found = env.discover(DavKind::Calendar).await;
        let DavDiscovery::NoneFound { tried } = &found else {
            panic!("{location}: {found:?}");
        };
        assert_eq!(
            tried[0].reason,
            DavTriedReason::RedirectRefused,
            "{location}"
        );
        // The redirect itself was not asked again anywhere.
        let paths: Vec<String> = env.dav.log().into_iter().map(|l| l.path).collect();
        assert_eq!(paths, ["/.well-known/caldav", "/SOGo/dav/"], "{location}");
    }
    assert_eq!(other.with(|s| s.connections), 0);
    assert!(other.log().is_empty());

    // Same host and port: followed, at most a few times.
    let env = env(DavState {
        sogo: false,
        ..DavState::default()
    })
    .await;
    env.dav.canned(
        "PROPFIND",
        "/.well-known/caldav",
        Canned::redirect("/loop/1"),
    );
    for i in 1..10 {
        env.dav.canned(
            "PROPFIND",
            &format!("/loop/{i}"),
            Canned::redirect(&format!("/loop/{}", i + 1)),
        );
    }
    let DavDiscovery::NoneFound { tried } = env.discover(DavKind::Calendar).await else {
        panic!("found");
    };
    assert_eq!(tried[0].reason, DavTriedReason::RedirectRefused);
    let loops = env
        .dav
        .log()
        .iter()
        .filter(|l| l.path.starts_with("/loop/"))
        .count();
    assert_eq!(loops, super::MAX_REDIRECTS);
}

#[tokio::test]
async fn hrefs_off_the_host_or_outside_the_home_are_ignored() {
    let env = env(DavState::default()).await;
    env.dav.add_collection(DavKind::Calendar, "mine", "Mine");
    let calendar = |href: &str| {
        format!(
            "<D:response><D:href>{href}</D:href><D:propstat><D:prop><D:resourcetype>\
             <D:collection/><C:calendar/></D:resourcetype></D:prop>\
             <D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>"
        )
    };
    let port = env.dav.port;
    env.dav.with(|s| {
        s.extra_home_members = vec![
            calendar("https://evil.example/SOGo/dav/ada@example.org/Calendar/x/"),
            calendar(&format!("https://127.0.0.1:{}/x/", port + 1)),
            calendar("/SOGo/dav/bob@example.org/Calendar/shared/"),
            calendar("../../bob@example.org/Calendar/other/"),
        ];
    });
    let found = env.discover(DavKind::Calendar).await;
    let DavDiscovery::Found {
        collections,
        skipped,
    } = &found
    else {
        panic!("{found:?}");
    };
    assert_eq!(collections.len(), 1, "{found:?}");
    assert_eq!(*skipped, 4);

    // A principal off the host is no principal, and is never asked.
    env.dav.clear_log();
    env.dav.canned(
        "PROPFIND",
        "/SOGo/dav/",
        Canned::xml(
            207,
            "<D:multistatus xmlns:D=\"DAV:\"><D:response><D:href>/SOGo/dav/</D:href>\
             <D:propstat><D:prop><D:current-user-principal><D:href>https://evil.example/p/\
             </D:href></D:current-user-principal></D:prop><D:status>HTTP/1.1 200 OK</D:status>\
             </D:propstat></D:response></D:multistatus>",
        ),
    );
    let DavDiscovery::NoneFound { tried } = env.discover(DavKind::Calendar).await else {
        panic!("found");
    };
    assert_eq!(
        tried.iter().map(|t| t.reason).collect::<Vec<_>>(),
        [DavTriedReason::NoPrincipal, DavTriedReason::NoPrincipal]
    );
    assert!(env.dav.log().iter().all(|l| l.path != "/p/"));
}

#[tokio::test]
async fn xml_with_a_dtd_or_entities_is_refused() {
    let env = env(DavState::default()).await;
    let laughs = "<?xml version=\"1.0\"?><!DOCTYPE m [<!ENTITY a \"aaaaaaaaaa\">\
                  <!ENTITY b \"&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;\">]>\
                  <D:multistatus xmlns:D=\"DAV:\"><D:response><D:href>&b;</D:href>\
                  </D:response></D:multistatus>";
    env.dav
        .canned("PROPFIND", "/.well-known/caldav", Canned::xml(207, laughs));
    env.dav.canned(
        "PROPFIND",
        "/SOGo/dav/",
        Canned::xml(
            207,
            "<D:multistatus xmlns:D=\"DAV:\"><D:response><D:href>&ext;</D:href>\
             </D:response></D:multistatus>",
        ),
    );
    let DavDiscovery::NoneFound { tried } = env.discover(DavKind::Calendar).await else {
        panic!("found");
    };
    assert_eq!(
        tried.iter().map(|t| t.reason).collect::<Vec<_>>(),
        [DavTriedReason::NotDav, DavTriedReason::NotDav]
    );
}

// ------------------------------------------------------- bounds and states

#[tokio::test]
async fn oversized_answers_are_cut_off() {
    let env = env(DavState::default()).await;
    // Streams past the cap without announcing a length.
    let big = format!(
        "<D:multistatus xmlns:D=\"DAV:\">{}</D:multistatus>",
        " ".repeat(MAX_SMALL_BYTES + 1)
    );
    env.dav.canned(
        "PROPFIND",
        "/.well-known/caldav",
        Canned {
            no_length: true,
            ..Canned::xml(207, big)
        },
    );
    let err = env
        .handle
        .discover_dav(env.account.id, DavKind::Calendar)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ServerRejected, "{err:?}");
    assert!(
        err.message.contains("calendar and contacts service (DAV)"),
        "{err:?}"
    );
    assert!(!err.message.contains("IMAP"), "{err:?}");

    // An announced length over the cap stops it before the body.
    env.dav.canned(
        "PROPFIND",
        "/.well-known/caldav",
        Canned {
            declared_length: Some(10 * 1024 * 1024 * 1024),
            ..Canned::xml(207, "<x/>")
        },
    );
    let err = env
        .handle
        .discover_dav(env.account.id, DavKind::Calendar)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ServerRejected, "{err:?}");
}

#[tokio::test]
async fn slow_answers_end_in_time() {
    // No head in time: the service does not answer.
    let env = env_times(
        DavState::default(),
        DavTimes {
            head: Duration::from_millis(300),
            idle: Duration::from_millis(300),
            ..quick()
        },
    )
    .await;
    env.dav.canned(
        "PROPFIND",
        "/.well-known/caldav",
        Canned {
            delay: Some(Duration::from_secs(3)),
            ..Canned::status(404)
        },
    );
    let started = std::time::Instant::now();
    assert_eq!(
        env.discover(DavKind::Calendar).await,
        DavDiscovery::Unavailable {
            reason: DavUnavailable::NoAnswer
        }
    );
    assert!(started.elapsed() < Duration::from_secs(3));

    // A body that pauses too long.
    env.dav.canned(
        "PROPFIND",
        "/.well-known/caldav",
        Canned {
            trickle: Some(Duration::from_secs(1)),
            ..Canned::xml(207, "<D:multistatus xmlns:D=\"DAV:\"/>")
        },
    );
    assert_eq!(
        env.discover(DavKind::Calendar).await,
        DavDiscovery::Unavailable {
            reason: DavUnavailable::NoAnswer
        }
    );

    // A body that keeps coming, just fast enough: the whole operation's
    // limit ends it.
    let env = env_times(
        DavState::default(),
        DavTimes {
            discovery: Duration::from_millis(800),
            ..quick()
        },
    )
    .await;
    env.dav.canned(
        "PROPFIND",
        "/.well-known/caldav",
        Canned {
            trickle: Some(Duration::from_millis(20)),
            ..Canned::xml(207, " ".repeat(10_000))
        },
    );
    let started = std::time::Instant::now();
    let err = env
        .handle
        .discover_dav(env.account.id, DavKind::Calendar)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Timeout, "{err:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn an_unusable_service_is_a_typed_outcome() {
    // Plain HTTP on the port: not HTTPS.
    let cert = TestCert::new(&["127.0.0.1"]);
    let env = env_with(
        DavState::default(),
        &cert,
        &cert,
        false,
        ConnectPolicy::desktop(),
        quick(),
    )
    .await;
    assert_eq!(
        env.discover(DavKind::Calendar).await,
        DavDiscovery::Unavailable {
            reason: DavUnavailable::NotHttps
        }
    );
    // A certificate that is not trusted.
    let untrusted = TestCert::new(&["127.0.0.1"]);
    let env = env_with(
        DavState::default(),
        &untrusted,
        &cert,
        true,
        ConnectPolicy::desktop(),
        quick(),
    )
    .await;
    assert_eq!(
        env.discover(DavKind::Calendar).await,
        DavDiscovery::Unavailable {
            reason: DavUnavailable::Tls
        }
    );
    assert!(env.dav.log().is_empty(), "the password went before TLS");
    // An address the policy refuses: nothing connects.
    let dav = FakeDav::start(Some(cert.server_config.clone()), DavState::default()).await;
    let imap = FakeServer::start(FakeConfig {
        user: USER.into(),
        password: PASSWORD.into(),
        ..FakeConfig::default()
    })
    .await;
    let connector = DavConnector::new(Dialer::new(ConnectPolicy::server()))
        .with_tls(TlsSource::Fixed(
            config_with_roots(vec![cert.cert.clone()]).unwrap(),
        ))
        .with_port(dav.port);
    let scope = Engine::with_dav(Connector::for_tests(TlsSource::Platform, true), connector);
    let handle = scope.for_owner(OwnerId::local());
    let mut config = AccountConfig::mailcow("Ada", USER, "127.0.0.1");
    config.imap = ServerEndpoint::new("127.0.0.1", imap.port, TransportSecurity::None);
    config.smtp = ServerEndpoint::new("127.0.0.1", 2525, TransportSecurity::None);
    let account = handle
        .add_account(config, Secret::from(PASSWORD))
        .await
        .unwrap();
    assert_eq!(
        handle
            .discover_dav(account.id, DavKind::Calendar)
            .await
            .unwrap(),
        DavDiscovery::Unavailable {
            reason: DavUnavailable::NotAllowed
        }
    );
    assert_eq!(dav.with(|s| s.connections), 0);
    // Nothing listening: unreachable.
    let port = dav.port;
    drop(dav);
    let connector = DavConnector::new(Dialer::new(ConnectPolicy::desktop()))
        .with_tls(TlsSource::Fixed(
            config_with_roots(vec![cert.cert.clone()]).unwrap(),
        ))
        .with_port(port)
        .with_times(quick());
    let scope = Engine::with_dav(Connector::for_tests(TlsSource::Platform, true), connector);
    let handle = scope.for_owner(OwnerId::local());
    let mut config = AccountConfig::mailcow("Ada", USER, "127.0.0.1");
    config.imap = ServerEndpoint::new("127.0.0.1", imap.port, TransportSecurity::None);
    config.smtp = ServerEndpoint::new("127.0.0.1", 2525, TransportSecurity::None);
    let account = handle
        .add_account(config, Secret::from(PASSWORD))
        .await
        .unwrap();
    assert_eq!(
        handle
            .discover_dav(account.id, DavKind::Calendar)
            .await
            .unwrap(),
        DavDiscovery::Unavailable {
            reason: DavUnavailable::Unreachable
        }
    );
}

#[tokio::test]
async fn without_a_saved_password_nothing_is_asked() {
    let env = env(DavState::default()).await;
    env.handle
        .remove_password(env.account.id, SecretKind::ImapPassword)
        .await
        .unwrap();
    let err = env
        .handle
        .discover_dav(env.account.id, DavKind::Calendar)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::AuthenticationFailed);
    assert_eq!(env.dav.with(|s| s.connections), 0);
}

// ------------------------------------------------------------------- sync

const EVENT_A: &[u8] =
    b"BEGIN:VCALENDAR\r\nSUMMARY:Lunch & <talk> caf\xc3\xa9\r\nEND:VCALENDAR\r\n";
const EVENT_B: &[u8] = b"BEGIN:VCALENDAR\r\nSUMMARY:B\r\nEND:VCALENDAR\r\n";
const EVENT_C: &[u8] = b"BEGIN:VCALENDAR\r\nSUMMARY:C\r\nEND:VCALENDAR\r\n";

#[tokio::test]
async fn sync_tokens_bring_only_the_changes() {
    let env = env(DavState::default()).await;
    let path = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    env.dav.put_item(&path, "a.ics", EVENT_A);
    env.dav.put_item(&path, "b.ics", EVENT_B);
    let id = env.calendar(&path).await;

    let report = env.sync(id).await;
    assert_eq!(report.method, DavSyncMethod::FullSync);
    assert_eq!((report.changed, report.removed), (2, 0));
    assert!(report.complete);
    assert_eq!(
        env.items(id).await,
        [
            (format!("{path}a.ics"), EVENT_A.to_vec()),
            (format!("{path}b.ics"), EVENT_B.to_vec()),
        ]
    );

    // Change one, delete one, add one.
    env.dav.put_item(&path, "a.ics", EVENT_C);
    env.dav.delete_item(&path, "b.ics");
    env.dav.put_item(&path, "c.ics", EVENT_C);
    env.dav.clear_log();
    let report = env.sync(id).await;
    assert_eq!(report.method, DavSyncMethod::SyncToken);
    assert_eq!((report.changed, report.removed), (2, 1));
    assert_eq!(
        env.items(id).await,
        [
            (format!("{path}a.ics"), EVENT_C.to_vec()),
            (format!("{path}c.ics"), EVENT_C.to_vec()),
        ]
    );
    let first = &env.dav.log()[0];
    assert_eq!(first.method, "REPORT");
    assert!(
        first.body.contains("http://example.org/ns/sync/3"),
        "{}",
        first.body
    );

    // Nothing changed: nothing fetched.
    env.dav.clear_log();
    let report = env.sync(id).await;
    assert_eq!((report.changed, report.removed), (0, 0));
    assert_eq!(env.dav.log().len(), 1);
    let collections = env
        .handle
        .dav_collections(env.account.id, DavKind::Calendar)
        .await
        .unwrap();
    assert!(collections[0].last_synced_at.is_some());
}

#[tokio::test]
async fn a_refused_sync_token_starts_a_full_resync() {
    let env = env(DavState::default()).await;
    let path = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    env.dav.put_item(&path, "a.ics", EVENT_A);
    env.dav.put_item(&path, "b.ics", EVENT_B);
    let id = env.calendar(&path).await;
    env.sync(id).await;

    env.dav.with(|s| s.expire_tokens = true);
    env.dav.put_item(&path, "a.ics", EVENT_C);
    env.dav.delete_item(&path, "b.ics");
    env.dav.clear_log();
    let report = env.sync(id).await;
    assert!(report.token_refused);
    assert_eq!(report.method, DavSyncMethod::FullSync);
    // Only the changed item was fetched; the gone one removed.
    assert_eq!((report.changed, report.removed), (1, 1));
    assert_eq!(
        env.items(id).await,
        [(format!("{path}a.ics"), EVENT_C.to_vec())]
    );
    assert_eq!(env.dav.with(|s| s.multiget_sizes.last().copied()), Some(1));
}

#[tokio::test]
async fn without_sync_tokens_the_ctag_and_etags_are_used() {
    let env = env(DavState {
        sync_tokens: false,
        ..DavState::default()
    })
    .await;
    let path = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    env.dav.put_item(&path, "a.ics", EVENT_A);
    env.dav.put_item(&path, "b.ics", EVENT_B);
    let id = env.calendar(&path).await;
    let report = env.sync(id).await;
    assert_eq!(report.method, DavSyncMethod::EtagListing);
    assert_eq!(report.changed, 2);

    // Same ctag: one small request, nothing else.
    env.dav.clear_log();
    let report = env.sync(id).await;
    assert_eq!(report.method, DavSyncMethod::Unchanged);
    let log = env.dav.log();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].depth.as_deref(), Some("0"));

    env.dav.put_item(&path, "b.ics", EVENT_C);
    env.dav.delete_item(&path, "a.ics");
    let report = env.sync(id).await;
    assert_eq!(report.method, DavSyncMethod::EtagListing);
    assert_eq!((report.changed, report.removed), (1, 1));
    assert_eq!(
        env.items(id).await,
        [(format!("{path}b.ics"), EVENT_C.to_vec())]
    );

    // Without a ctag either, the listing every time.
    env.dav.with(|s| s.ctags = false);
    let report = env.sync(id).await;
    assert_eq!(report.method, DavSyncMethod::EtagListing);
    assert_eq!(report.changed, 0);
}

#[tokio::test]
async fn changes_are_fetched_in_bounded_batches() {
    let env = env(DavState::default()).await;
    let path = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    for i in 0..120 {
        env.dav.put_item(&path, &format!("{i:03}.ics"), EVENT_B);
    }
    let id = env.calendar(&path).await;
    let report = env.sync(id).await;
    assert_eq!(report.changed, 120);
    assert_eq!(
        env.dav.with(|s| s.multiget_sizes.clone()),
        [super::MULTIGET_BATCH, super::MULTIGET_BATCH, 20]
    );
    assert_eq!(env.items(id).await.len(), 120);

    // Without multiget: one GET each.
    env.dav.with(|s| s.multiget = false);
    env.dav.put_item(&path, "000.ics", EVENT_A);
    env.dav.put_item(&path, "001.ics", EVENT_A);
    env.dav.clear_log();
    let report = env.sync(id).await;
    assert_eq!(report.changed, 2);
    assert_eq!(
        env.dav.log().iter().filter(|l| l.method == "GET").count(),
        2
    );
}

#[tokio::test]
async fn an_item_too_large_is_left_out() {
    let env = env(DavState::default()).await;
    let path = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    env.dav.put_item(&path, "a.ics", EVENT_A);
    env.dav
        .put_item(&path, "huge.ics", &vec![b'x'; MAX_ITEM_BYTES + 1]);
    let id = env.calendar(&path).await;
    let report = env.sync(id).await;
    assert_eq!((report.changed, report.too_large), (1, 1));
    assert_eq!(env.items(id).await.len(), 1);
}

#[tokio::test]
async fn members_outside_the_collection_are_never_fetched() {
    let env = env(DavState::default()).await;
    let path = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    env.dav.put_item(&path, "a.ics", EVENT_A);
    let member = |href: &str| {
        format!(
            "<D:response><D:href>{href}</D:href><D:propstat><D:prop><D:getetag>\"x\"\
             </D:getetag></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat>\
             </D:response>"
        )
    };
    env.dav.with(|s| {
        s.collections[0].extra_members = vec![
            member("https://evil.example/x.ics"),
            member("/SOGo/dav/bob@example.org/Calendar/work/x.ics"),
            member("../other/x.ics"),
            member("/SOGo/dav/ada@example.org/Calendar/work/x.ics?y=1"),
        ];
    });
    let id = env.calendar(&path).await;
    let report = env.sync(id).await;
    assert_eq!(report.changed, 1);
    for l in env.dav.log() {
        assert!(!l.body.contains("evil"), "{}", l.body);
        assert!(!l.body.contains("bob@"), "{}", l.body);
        assert!(!l.body.contains("other/x"), "{}", l.body);
    }
}

#[tokio::test]
async fn sync_outcomes_are_states_too() {
    let env = env(DavState::default()).await;
    let path = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    env.dav.put_item(&path, "a.ics", EVENT_A);
    let id = env.calendar(&path).await;
    env.sync(id).await;
    env.dav.with(|s| s.password = "changed".into());
    assert_eq!(
        env.handle.sync_dav_collection(id).await.unwrap(),
        DavSync::SignInRefused
    );
    // What was stored stays.
    assert_eq!(env.items(id).await.len(), 1);
}

// ---------------------------------------------------------------- storage

#[tokio::test]
async fn rediscovery_keeps_choices_and_drops_what_is_gone() {
    let env = env(DavState::default()).await;
    let work = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    let home = env.dav.add_collection(DavKind::Calendar, "home", "Home");
    env.dav.put_item(&work, "a.ics", EVENT_A);
    let id = env.calendar(&work).await;
    env.sync(id).await;
    let hidden = env
        .handle
        .set_dav_collection_shown(id, false)
        .await
        .unwrap();
    assert!(!hidden.shown);

    env.dav.with(|s| s.collections.retain(|c| c.path != home));
    let DavDiscovery::Found { collections, .. } = env.discover(DavKind::Calendar).await else {
        panic!("none");
    };
    assert_eq!(collections.len(), 1);
    assert_eq!(collections[0].id, id);
    assert!(!collections[0].shown);
    assert_eq!(env.items(id).await.len(), 1);

    // None found keeps what was stored.
    env.dav.with(|s| {
        s.well_known = WellKnown::NotFound;
        s.sogo = false;
    });
    assert!(matches!(
        env.discover(DavKind::Calendar).await,
        DavDiscovery::NoneFound { .. }
    ));
    assert_eq!(
        env.handle
            .dav_collections(env.account.id, DavKind::Calendar)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn removing_the_account_drops_its_dav_data() {
    let env = env(DavState::default()).await;
    let path = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    env.dav.put_item(&path, "a.ics", EVENT_A);
    let id = env.calendar(&path).await;
    env.sync(id).await;
    let account = env.account.id;
    let rows = || async {
        env.scope
            .db_for_tests()
            .call(move |s| s.dav_rows(account))
            .await
            .unwrap()
    };
    assert_eq!(rows().await, (1, 1));
    env.handle.remove_account(account).await.unwrap();
    assert_eq!(rows().await, (0, 0));
    let err = env
        .handle
        .dav_items(id, Paging::default())
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}

/// Pointing the account at another mail host drops its DAV data in the
/// same transaction, and a sync of the old host stores nothing after it.
#[tokio::test]
async fn re_pointing_the_account_drops_its_dav_data() {
    let env = env(DavState::default()).await;
    let path = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    env.dav.put_item(&path, "a.ics", EVENT_A);
    let id = env.calendar(&path).await;
    env.sync(id).await;
    let account = env.account.id;
    let owner = OwnerId::local();
    let db = env.scope.db_for_tests().clone();

    // Another IMAP port on the same host keeps it.
    let mut config = env.account.config.clone();
    config.imap.port += 1;
    let (o, c) = (owner.clone(), config.clone());
    db.call(move |s| s.update_account_servers(&o, account, &c, None))
        .await
        .unwrap();
    assert_eq!(db.call(move |s| s.dav_rows(account)).await.unwrap(), (1, 1));

    // Another host drops it.
    config.imap.host = "imap.example.net".into();
    let (o, c) = (owner.clone(), config.clone());
    db.call(move |s| s.update_account_servers(&o, account, &c, None))
        .await
        .unwrap();
    assert_eq!(db.call(move |s| s.dav_rows(account)).await.unwrap(), (0, 0));

    // A sync that read the old host stores nothing now.
    let o = owner.clone();
    let stored = db
        .call(move |s| {
            s.store_dav_items(
                &o,
                account,
                id,
                "127.0.0.1",
                &[crate::store::NewItem {
                    href: "/x/a.ics",
                    key: "/x/a.ics",
                    etag: None,
                    raw: b"x",
                    index: &crate::store::ItemIndex::of(DavKind::Calendar, b"x"),
                }],
                default_caps(),
            )
        })
        .await
        .unwrap();
    assert_eq!(stored, None);
    let o = owner.clone();
    let found = crate::dav::discover::FoundCollection::for_tests(CALENDAR_HOME, &path);
    let replaced = db
        .call(move |s| {
            s.replace_dav_collections(&o, account, DavKind::Calendar, "127.0.0.1", &[found], BIG)
        })
        .await
        .unwrap();
    assert_eq!(replaced, None);
    // And nothing is asked of any host for the dropped collection.
    env.dav.clear_log();
    let err = env.handle.sync_dav_collection(id).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    assert!(env.dav.log().is_empty());
}

fn default_caps() -> DavCaps {
    let limits = crate::EngineLimits::default();
    DavCaps::new(
        Cap {
            items: limits.max_dav_items_per_account,
            bytes: limits.max_dav_bytes_per_account,
        },
        Cap {
            items: limits.max_dav_items_per_owner,
            bytes: limits.max_dav_bytes_per_owner,
        },
    )
}

const BIG: Cap = Cap {
    items: u64::MAX,
    bytes: u64::MAX,
};

/// Stores `size`-byte items named `names` in collection `id` of the local
/// owner's `account` within `caps`.
async fn store_items(
    db: &crate::engine::Db,
    account: crate::model::AccountId,
    id: DavCollectionId,
    names: Vec<String>,
    size: usize,
    caps: DavCaps,
) -> ItemsStored {
    db.call(move |s| {
        let raw = vec![b'x'; size];
        let kind = s
            .dav_collection(&OwnerId::local(), id)?
            .map_or(DavKind::Calendar, |c| c.public.kind);
        let index = crate::store::ItemIndex::of(kind, &raw);
        let items: Vec<crate::store::NewItem<'_>> = names
            .iter()
            .map(|n| crate::store::NewItem {
                href: n,
                key: n,
                etag: None,
                raw: &raw,
                index: &index,
            })
            .collect();
        s.store_dav_items(&OwnerId::local(), account, id, "127.0.0.1", &items, caps)
    })
    .await
    .unwrap()
    .unwrap()
}

/// Every collection's running totals agree with its items.
async fn assert_totals(db: &crate::engine::Db) {
    for (id, kept, counted) in db.call(|s| s.dav_totals()).await.unwrap() {
        assert_eq!(kept, counted, "collection {id}");
    }
}

#[tokio::test]
async fn the_storage_caps_hold() {
    let env = env(DavState::default()).await;
    let path = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    let id = env.calendar(&path).await;
    let account = env.account.id;
    let db = env.scope.db_for_tests().clone();
    let collection = |items: u64, bytes: u64| DavCaps {
        collection: Cap { items, bytes },
        account: BIG,
        owner: BIG,
    };
    let names = |range: std::ops::Range<usize>| -> Vec<String> {
        range.map(|i| format!("{path}{i}.ics")).collect()
    };
    // At most 3 items.
    let done = store_items(&db, account, id, names(0..5), 1, collection(3, 1_000)).await;
    assert_eq!(
        (done.stored, done.limit),
        (3, Some(DavStorageLimit::Collection))
    );
    // Replacing one counts its new size only.
    let done = store_items(&db, account, id, names(0..1), 10, collection(3, 1_000)).await;
    assert_eq!((done.stored, done.limit), (1, None));
    // At most 20 bytes: 10 + 1 + 1 stored, +9 fits, +1 more does not.
    let done = store_items(&db, account, id, names(1..2), 9, collection(10, 20)).await;
    assert_eq!((done.stored, done.limit), (1, None));
    let done = store_items(&db, account, id, names(5..6), 2, collection(10, 20)).await;
    assert_eq!(
        (done.stored, done.limit),
        (0, Some(DavStorageLimit::Collection))
    );
    assert_totals(&db).await;

    // The account and owner caps count every collection: 3 items, 21 bytes
    // stored so far.
    let other = env.dav.add_collection(DavKind::Calendar, "home", "Home");
    let DavDiscovery::Found { collections, .. } = env.discover(DavKind::Calendar).await else {
        panic!("none");
    };
    let other = collections.iter().find(|c| c.href == other).unwrap().id;
    let other_name = |i: usize| vec![format!("/SOGo/dav/ada@example.org/Calendar/home/{i}.ics")];
    let account_cap = DavCaps {
        collection: BIG,
        account: Cap {
            items: 4,
            bytes: 1_000,
        },
        owner: BIG,
    };
    let done = store_items(&db, account, other, other_name(0), 1, account_cap).await;
    assert_eq!((done.stored, done.limit), (1, None));
    let done = store_items(&db, account, other, other_name(1), 1, account_cap).await;
    assert_eq!(
        (done.stored, done.limit),
        (0, Some(DavStorageLimit::Account))
    );
    let owner_cap = DavCaps {
        collection: BIG,
        account: BIG,
        owner: Cap {
            items: 100,
            bytes: 30,
        },
    };
    // 21 bytes so far: +8 fits, then +2 is one over, +1 fills it exactly.
    let done = store_items(&db, account, other, other_name(1), 8, owner_cap).await;
    assert_eq!((done.stored, done.limit), (1, None));
    let done = store_items(&db, account, other, other_name(2), 2, owner_cap).await;
    assert_eq!((done.stored, done.limit), (0, Some(DavStorageLimit::Owner)));
    let done = store_items(&db, account, other, other_name(2), 1, owner_cap).await;
    assert_eq!((done.stored, done.limit), (1, None));
    // Used up: the check before fetching says so.
    let full = db
        .call(move |s| s.dav_cap_full(&OwnerId::local(), account, other, owner_cap))
        .await
        .unwrap();
    assert_eq!(full, Some(DavStorageLimit::Owner));
    assert_totals(&db).await;

    // The page byte limit, with the engine's own caps.
    let done = store_items(&db, account, id, names(10..30), 1024 * 1024, default_caps()).await;
    assert_eq!(done.stored, 20);
    // A page stops at its byte limit.
    let page = env.handle.dav_items(id, Paging::first(100)).await.unwrap();
    assert!(page.len() < 23, "{}", page.len());
    let bytes: usize = page.iter().map(|i| i.raw.len()).sum();
    assert!(bytes >= super::MAX_PAGE_BYTES, "{bytes}");
    assert!(bytes < super::MAX_PAGE_BYTES + 1024 * 1024 + 100, "{bytes}");
}

#[tokio::test]
async fn one_dav_operation_per_account_at_a_time() {
    let env = env(DavState::default()).await;
    env.dav.canned(
        "PROPFIND",
        "/.well-known/caldav",
        Canned {
            delay: Some(Duration::from_millis(800)),
            ..Canned::status(404)
        },
    );
    let handle = env.handle.clone();
    let account = env.account.id;
    let first = tokio::spawn(async move { handle.discover_dav(account, DavKind::Calendar).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let err = env
        .handle
        .discover_dav(account, DavKind::Contacts)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Busy);
    assert!(first.await.unwrap().is_ok());
}

#[test]
fn engine_errors_of_the_service_never_read_as_imap() {
    let err = crate::Error::dav(crate::Error::Connect {
        server: "DAV",
        source: Box::new(crate::Error::Timeout("x")),
    });
    let client = crate::MailError::from_internal(&err, true);
    assert_eq!(client.code, ErrorCode::ConnectionFailed);
    assert!(
        client
            .message
            .contains("calendar and contacts service (DAV)"),
        "{client:?}"
    );
    let err = crate::Error::dav(crate::Error::CommandFailed {
        command: "REPORT",
        code: Some("500".into()),
        reason: "secret server text".into(),
    });
    assert!(!err.to_string().contains("secret"), "{err}");
    let client = crate::MailError::from_internal(&err, false);
    assert!(!client.message.contains("secret"), "{client:?}");
    assert!(!client.message.contains("IMAP"), "{client:?}");
}

/// The running totals agree with the items after every kind of write:
/// insert, replace, removal at the end of a sync, a full listing's
/// clean-up, a collection dropped by rediscovery, and the account removed.
#[tokio::test]
async fn running_totals_follow_every_change() {
    let env = env(DavState::default()).await;
    let work = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    let home = env.dav.add_collection(DavKind::Calendar, "home", "Home");
    env.dav.put_item(&work, "a.ics", EVENT_A);
    env.dav.put_item(&work, "b.ics", EVENT_B);
    env.dav.put_item(&home, "c.ics", EVENT_C);
    let DavDiscovery::Found { collections, .. } = env.discover(DavKind::Calendar).await else {
        panic!("none");
    };
    let db = env.scope.db_for_tests().clone();
    for c in &collections {
        env.sync(c.id).await;
    }
    assert_totals(&db).await;
    let totals = db.call(|s| s.dav_totals()).await.unwrap();
    let bytes = i64::try_from(EVENT_A.len() + EVENT_B.len()).unwrap();
    assert!(
        totals.iter().any(|(_, kept, _)| *kept == (2, bytes)),
        "{totals:?}"
    );

    // Replaced with another size, removed.
    env.dav.put_item(&work, "a.ics", &[b'y'; 300]);
    env.dav.delete_item(&work, "b.ics");
    let work_id = collections.iter().find(|c| c.href == work).unwrap().id;
    let report = env.sync(work_id).await;
    assert_eq!((report.changed, report.removed), (1, 1));
    assert_totals(&db).await;
    let totals = db.call(|s| s.dav_totals()).await.unwrap();
    assert!(
        totals.iter().any(|(_, kept, _)| *kept == (1, 300)),
        "{totals:?}"
    );

    // A full listing's clean-up (the token refused, an item gone meanwhile).
    env.dav.with(|s| s.expire_tokens = true);
    env.dav.delete_item(&work, "a.ics");
    let report = env.sync(work_id).await;
    assert!(report.token_refused);
    assert_eq!(report.removed, 1);
    assert_totals(&db).await;
    env.dav.with(|s| s.expire_tokens = false);

    // Rediscovery marks a collection gone (kept with its items, 30 days);
    // then the account goes, and everything with it.
    env.dav.with(|s| s.collections.retain(|c| c.path != home));
    env.discover(DavKind::Calendar).await;
    assert_totals(&db).await;
    let account = env.account.id;
    env.handle.remove_account(account).await.unwrap();
    assert_eq!(db.call(move |s| s.dav_rows(account)).await.unwrap(), (0, 0));
    assert_eq!(db.call(|s| s.dav_totals()).await.unwrap(), Vec::new());
}

/// An engine and account like [`env`], with engine limits of its own.
async fn env_limits(state: DavState, limits: crate::EngineLimits) -> Env {
    let cert = TestCert::new(&["127.0.0.1"]);
    let imap = FakeServer::start(FakeConfig {
        user: USER.into(),
        password: PASSWORD.into(),
        ..FakeConfig::default()
    })
    .await;
    let dav = FakeDav::start(Some(cert.server_config.clone()), state).await;
    let connector = DavConnector::new(Dialer::new(ConnectPolicy::desktop()))
        .with_tls(TlsSource::Fixed(
            config_with_roots(vec![cert.cert.clone()]).unwrap(),
        ))
        .with_port(dav.port)
        .with_times(quick());
    let scope = Engine::with_dav_parts(
        Connector::for_tests(TlsSource::Platform, true),
        crate::smtp::client::SmtpConnector::for_tests(TlsSource::Platform, true),
        connector,
        limits,
    );
    let handle = scope.for_owner(OwnerId::local());
    let mut config = AccountConfig::mailcow("Ada", USER, "127.0.0.1");
    config.imap = ServerEndpoint::new("127.0.0.1", imap.port, TransportSecurity::None);
    config.smtp = ServerEndpoint::new("127.0.0.1", 2525, TransportSecurity::None);
    let account = handle
        .add_account(config, Secret::from(PASSWORD))
        .await
        .unwrap();
    Env {
        imap,
        dav,
        scope,
        handle,
        account,
    }
}

/// Over the account's cap a sync is "too large to keep": what fits is
/// kept, the token stays, and the next sync stops before fetching.
#[tokio::test]
async fn a_sync_over_a_cap_is_too_large_to_keep() {
    let limits = crate::EngineLimits {
        max_dav_items_per_account: 3,
        ..crate::EngineLimits::default()
    };
    let env = env_limits(DavState::default(), limits).await;
    let path = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    for i in 0..5 {
        env.dav.put_item(&path, &format!("{i}.ics"), EVENT_B);
    }
    let id = env.calendar(&path).await;
    let outcome = env.handle.sync_dav_collection(id).await.unwrap();
    let DavSync::TooLargeToKeep { limit, report } = &outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(*limit, DavStorageLimit::Account);
    assert_eq!(report.changed, 3);
    assert!(!report.complete);
    assert_eq!(env.items(id).await.len(), 3);
    let json = serde_json::to_value(&outcome).unwrap();
    assert_eq!(json["outcome"], "too_large_to_keep");
    assert_eq!(json["limit"], "account");

    // Again: stops at once, nothing fetched, nothing lost; no loop.
    env.dav.clear_log();
    let outcome = env.handle.sync_dav_collection(id).await.unwrap();
    assert!(
        matches!(
            &outcome,
            DavSync::TooLargeToKeep { limit: DavStorageLimit::Account, report }
                if report.changed == 0
        ),
        "{outcome:?}"
    );
    let log = env.dav.log();
    assert!(log.iter().all(|l| !l.body.contains("multiget")));
    assert_eq!(log.len(), 1, "one listing, no fetch");
    assert_eq!(env.items(id).await.len(), 3);
    // The collection was never marked synced.
    let collections = env
        .handle
        .dav_collections(env.account.id, DavKind::Calendar)
        .await
        .unwrap();
    assert_eq!(collections[0].last_synced_at, None);
}

/// A sync whose answer comes in more parts than one sync reads keeps each
/// part's progress; the next sync continues, and a full listing spread over
/// several syncs still removes what it never listed.
#[tokio::test]
async fn truncated_sync_answers_keep_progress_per_round() {
    let env = env(DavState {
        sync_page: Some(1),
        ..DavState::default()
    })
    .await;
    let path = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    let total = super::MAX_SYNC_ROUNDS + 10;
    for i in 0..total {
        env.dav.put_item(&path, &format!("{i:03}.ics"), EVENT_B);
    }
    let id = env.calendar(&path).await;
    // Stored before but not on the server: removed when the full listing
    // ends.
    let account = env.account.id;
    let db = env.scope.db_for_tests().clone();
    store_items(
        &db,
        account,
        id,
        vec![format!("{path}stale.ics")],
        3,
        default_caps(),
    )
    .await;

    let report = env.sync(id).await;
    assert_eq!(report.method, DavSyncMethod::FullSync);
    assert_eq!(
        report.changed,
        u32::try_from(super::MAX_SYNC_ROUNDS).unwrap()
    );
    assert_eq!(report.removed, 0);
    assert!(!report.complete);
    assert_eq!(env.items(id).await.len(), super::MAX_SYNC_ROUNDS + 1);

    // The next sync continues from the stored token: only the rest.
    env.dav.clear_log();
    let report = env.sync(id).await;
    assert_eq!(report.method, DavSyncMethod::FullSync);
    assert_eq!((report.changed, report.removed), (10, 1));
    assert!(report.complete);
    let first = &env.dav.log()[0];
    assert!(
        first.body.contains(&format!(
            "http://example.org/ns/sync/{}",
            super::MAX_SYNC_ROUNDS + 1
        )),
        "{}",
        first.body
    );
    let items = env.items(id).await;
    assert_eq!(items.len(), total);
    assert!(items.iter().all(|(h, _)| !h.ends_with("stale.ics")));

    // Changes in parts too: a change, a removal, an addition.
    env.dav.put_item(&path, "000.ics", EVENT_A);
    env.dav.delete_item(&path, "001.ics");
    env.dav.put_item(&path, "new.ics", EVENT_C);
    let report = env.sync(id).await;
    assert_eq!(report.method, DavSyncMethod::SyncToken);
    assert_eq!((report.changed, report.removed), (2, 1));
    assert!(report.complete);
    assert_eq!(env.items(id).await.len(), total);
    assert_totals(&db).await;
}

#[tokio::test]
async fn compressed_answers_are_refused() {
    let gzip = |canned: Canned| Canned {
        headers: vec![("Content-Encoding".into(), "gzip".into())],
        ..canned
    };
    let first = env(DavState::default()).await;
    first.dav.canned(
        "PROPFIND",
        "/.well-known/caldav",
        gzip(Canned::xml(207, "<D:multistatus xmlns:D=\"DAV:\"/>")),
    );
    let err = first
        .handle
        .discover_dav(first.account.id, DavKind::Calendar)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ServerRejected, "{err:?}");
    assert!(
        err.message.contains("calendar and contacts service (DAV)"),
        "{err:?}"
    );
    // `identity` is no encoding.
    first.dav.canned(
        "PROPFIND",
        "/.well-known/caldav",
        Canned {
            headers: vec![("Content-Encoding".into(), "identity".into())],
            ..Canned::status(404)
        },
    );
    assert!(matches!(
        first.discover(DavKind::Calendar).await,
        DavDiscovery::NoneFound { .. } | DavDiscovery::Found { .. }
    ));

    // An item by GET, compressed: the sync fails and stores nothing.
    let second = env(DavState {
        multiget: false,
        ..DavState::default()
    })
    .await;
    let path = second.dav.add_collection(DavKind::Calendar, "work", "Work");
    second.dav.put_item(&path, "a.ics", EVENT_A);
    let id = second.calendar(&path).await;
    second.dav.canned(
        "GET",
        &format!("{path}a.ics"),
        gzip(Canned {
            status: 200,
            body: EVENT_A.to_vec(),
            ..Canned::default()
        }),
    );
    let err = second.handle.sync_dav_collection(id).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::ServerRejected, "{err:?}");
    assert_eq!(second.items(id).await, Vec::new());
}

/// A change (`PUT`, `DELETE`) answered with a redirect is never followed,
/// not even on the same host.
#[tokio::test]
async fn changes_are_never_redirected() {
    let cert = TestCert::new(&["127.0.0.1"]);
    let dav = FakeDav::start(Some(cert.server_config.clone()), DavState::default()).await;
    let path = dav.add_collection(DavKind::Calendar, "work", "Work");
    let item = format!("{path}a.ics");
    dav.canned("PUT", &item, Canned::redirect("/elsewhere/a.ics"));
    dav.canned("DELETE", &item, Canned::redirect("/elsewhere/a.ics"));
    let connector = DavConnector::new(Dialer::new(ConnectPolicy::desktop()))
        .with_tls(TlsSource::Fixed(
            config_with_roots(vec![cert.cert.clone()]).unwrap(),
        ))
        .with_port(dav.port)
        .with_times(quick());
    let mut config = AccountConfig::mailcow("Ada", USER, "127.0.0.1");
    config.imap = ServerEndpoint::new("127.0.0.1", 993, TransportSecurity::Tls);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let mut session = connector
        .open(&config, USER, &Secret::from(PASSWORD), None, deadline)
        .await
        .unwrap();
    let url = session.endpoint().url(&item).unwrap();
    let err = session
        .put(
            url.clone(),
            EVENT_A.to_vec(),
            "text/calendar",
            super::client::Condition::IfNoneMatchAny,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&err, crate::Error::Protocol(m) if m == super::client::WRITE_REDIRECTED),
        "{err:?}"
    );
    let err = session.delete(url, "\"e1\"".into()).await.unwrap_err();
    assert!(
        matches!(&err, crate::Error::Protocol(m) if m == super::client::WRITE_REDIRECTED),
        "{err:?}"
    );
    let asked: Vec<(String, String)> = dav.log().into_iter().map(|l| (l.method, l.path)).collect();
    assert_eq!(
        asked,
        [
            ("PUT".to_owned(), item.clone()),
            ("DELETE".to_owned(), item)
        ]
    );
}

/// The lowered multiget cap: a batch over it is asked again in halves, and
/// one item still over it (its XML escaping makes it larger) by `GET`.
#[tokio::test]
async fn large_multiget_answers_are_halved_then_fetched_alone() {
    let env = env(DavState::default()).await;
    let path = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    let big = vec![b'x'; 1536 * 1024];
    for name in ["a.ics", "b.ics", "c.ics"] {
        env.dav.put_item(&path, name, &big);
    }
    let id = env.calendar(&path).await;
    let report = env.sync(id).await;
    assert_eq!((report.changed, report.too_large), (3, 0));
    assert_eq!(env.dav.with(|s| s.multiget_sizes.clone()), [3, 1, 2]);

    // Within the item limit, but over the multiget cap once escaped.
    let escaped = vec![b'&'; MAX_ITEM_BYTES - 1024];
    env.dav.put_item(&path, "d.ics", &escaped);
    env.dav.clear_log();
    let report = env.sync(id).await;
    assert_eq!((report.changed, report.too_large), (1, 0));
    assert_eq!(
        env.dav.log().iter().filter(|l| l.method == "GET").count(),
        1
    );
    assert!(env
        .items(id)
        .await
        .iter()
        .any(|(h, raw)| h.ends_with("d.ics") && *raw == escaped));
}

/// A full listing of the largest collection kept fits every limit of one
/// answer.
#[test]
fn a_listing_of_the_largest_collection_is_read() {
    use std::fmt::Write as _;
    let mut doc = String::from(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><D:multistatus xmlns:D=\"DAV:\">\
         <D:response><D:href>/SOGo/dav/ada@example.org/Calendar/personal/</D:href>\
         <D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop>\
         <D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>",
    );
    for i in 0..super::MAX_ITEMS_PER_COLLECTION {
        let _ = write!(
            doc,
            "<D:response><D:href>/SOGo/dav/ada@example.org/Calendar/personal/\
             {i:08X}-1A2B-3C4D-5E6F-7A8B9C0D1E2F.ics</D:href><D:propstat><D:prop>\
             <D:getetag>\"gcs{i:08}\"</D:getetag><D:resourcetype/></D:prop>\
             <D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>"
        );
    }
    doc.push_str("</D:multistatus>");
    assert!(doc.len() < super::MAX_LISTING_BYTES, "{}", doc.len());
    let m = xml::multistatus(doc.as_bytes()).unwrap();
    assert_eq!(m.responses.len(), super::MAX_ITEMS_PER_COLLECTION + 1);
}

/// Pointing the account at another mail host ends its running DAV sync
/// (and waits for it) before the change is saved.
#[tokio::test]
async fn re_pointing_the_account_ends_a_running_dav_operation() {
    use crate::net::{FixedDns, Resolver};
    let dns = FixedDns::new();
    let local = std::net::IpAddr::from([127, 0, 0, 1]);
    dns.set("mail.example.org", &[local]);
    dns.set("mail2.example.org", &[local]);
    let dialer = Dialer::with_resolver(ConnectPolicy::desktop(), Resolver::Fixed(dns.clone()));
    let cert = TestCert::new(&["mail.example.org"]);
    let dav = FakeDav::start(Some(cert.server_config.clone()), DavState::default()).await;
    let imap = FakeServer::start(FakeConfig {
        user: USER.into(),
        password: PASSWORD.into(),
        ..FakeConfig::default()
    })
    .await;
    let smtp = crate::smtp::fake::FakeSmtpServer::start(crate::smtp::fake::FakeSmtpConfig {
        user: USER.into(),
        password: PASSWORD.into(),
        ..crate::smtp::fake::FakeSmtpConfig::default()
    })
    .await;
    let connector = DavConnector::new(dialer.clone())
        .with_tls(TlsSource::Fixed(
            config_with_roots(vec![cert.cert.clone()]).unwrap(),
        ))
        .with_port(dav.port)
        .with_times(quick());
    let scope = Engine::with_dav_parts(
        Connector::for_tests(TlsSource::Platform, true).with_dialer(dialer.clone()),
        crate::smtp::client::SmtpConnector::for_tests(TlsSource::Platform, true)
            .with_dialer(dialer),
        connector,
        crate::EngineLimits::default(),
    );
    let handle = scope.for_owner(OwnerId::local());
    let mut config = AccountConfig::mailcow("Ada", USER, "mail.example.org");
    config.imap = ServerEndpoint::new("mail.example.org", imap.port, TransportSecurity::None);
    config.smtp = ServerEndpoint::new("mail.example.org", smtp.port, TransportSecurity::None);
    let account = handle
        .add_account(config, Secret::from(PASSWORD))
        .await
        .unwrap();
    let path = dav.add_collection(DavKind::Calendar, "work", "Work");
    dav.put_item(&path, "a.ics", EVENT_A);
    let DavDiscovery::Found { collections, .. } = handle
        .discover_dav(account.id, DavKind::Calendar)
        .await
        .unwrap()
    else {
        panic!("none");
    };
    let id = collections[0].id;
    // The sync hangs on its first request.
    dav.canned(
        "REPORT",
        &path,
        Canned {
            delay: Some(Duration::from_secs(8)),
            ..Canned::status(404)
        },
    );
    let syncing = {
        let handle = handle.clone();
        tokio::spawn(async move { handle.sync_dav_collection(id).await })
    };
    tokio::time::sleep(Duration::from_millis(500)).await;
    let started = std::time::Instant::now();
    let update = handle
        .update_servers(
            account.id,
            ServerEndpoint::new("mail2.example.org", imap.port, TransportSecurity::None),
            ServerEndpoint::new("mail2.example.org", smtp.port, TransportSecurity::None),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    assert!(
        matches!(
            update,
            crate::ServerUpdate::Saved {
                mail_removed: true,
                ..
            }
        ),
        "{update:?}"
    );
    // Ended, not waited out.
    assert!(started.elapsed() < Duration::from_secs(5));
    let err = syncing.await.unwrap().unwrap_err();
    assert_eq!(err.code, ErrorCode::Busy, "{err:?}");
    let rows = scope
        .db_for_tests()
        .call(move |s| s.dav_rows(account.id))
        .await
        .unwrap();
    assert_eq!(rows, (0, 0));
    // The claim is free again.
    assert!(handle
        .discover_dav(account.id, DavKind::Contacts)
        .await
        .is_ok());
}

// ------------------------------------------------------------- contacts

const MIRA_CARD: &[u8] =
    b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Mira Okafor\r\nEMAIL:mira@okafor.example\r\nEND:VCARD\r\n";
const JONAS_CARD: &[u8] =
    b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Jonas Berg\r\nEMAIL:jonas@berg.example\r\nEND:VCARD\r\n";
const LIST_CARD: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Team\r\nKIND:group\r\nEND:VCARD\r\n";

/// Waits for the contacts sync of the account to end (at most
/// [`sync_wait`]), and returns how.
async fn contacts_outcome(env: &Env) -> crate::contacts::ContactsOutcome {
    let deadline = std::time::Instant::now() + sync_wait();
    loop {
        let sync = env.handle.contacts_sync(env.account.id).await.unwrap();
        if let crate::contacts::ContactsSyncState::Finished { outcome, .. } = sync.state {
            return outcome;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the contacts sync did not end within {:?}: {:?}",
            sync_wait(),
            sync.state
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// How long the tests wait for a contacts or calendar sync to end: as long
/// as the engine itself lets one run here (a discovery, then the sync of one
/// collection, with the times of [`quick`]), and a margin. A shorter wait
/// fails a sync the engine still allows: measured in the whole core suite,
/// the sync of `recipients_of_many_lists_of_unknown_members_stop_at_the_work_bound`
/// (500 lists of 1,000 members) took some 20 s on a 20-thread machine,
/// against 4 s alone (reading the cards 0.4-0.65 s and storing them
/// 1.4-1.9 s per batch of 50, against 0.17 s and 0.23 s alone), and the
/// earlier 20 s wait failed it. Longer when the engine tests run on
/// PostgreSQL: a fresh schema on a shared, loaded test disk can be slow. A
/// sync that never ends still fails the test.
fn sync_wait() -> Duration {
    #[cfg(feature = "postgres")]
    if crate::store::test_engines_on_postgres() {
        return Duration::from_secs(120);
    }
    let times = quick();
    times.discovery + times.sync + Duration::from_secs(10)
}

/// Syncs the account's contacts, waiting for the end, and returns how.
async fn sync_contacts_now(env: &Env) -> crate::contacts::ContactsOutcome {
    let sync = env
        .handle
        .sync_contacts(env.account.id, sync_wait())
        .await
        .unwrap();
    match sync.state {
        crate::contacts::ContactsSyncState::Finished { outcome, .. } => outcome,
        other => panic!("not finished within {:?}: {other:?}", sync_wait()),
    }
}

#[tokio::test]
async fn a_contacts_sync_finds_and_stores_the_address_books() {
    use crate::contacts::{ContactsOutcome, ContactsSyncState};
    let env = env(DavState::default()).await;
    // Nothing before the first sync.
    let before = env.handle.contacts_sync(env.account.id).await.unwrap();
    assert_eq!(
        (before.state, before.contacts),
        (ContactsSyncState::Idle, 0)
    );
    let personal = env
        .dav
        .add_collection(DavKind::Contacts, "personal", "Personal");
    let team = env.dav.add_collection(DavKind::Contacts, "team", "Team");
    env.dav.add_collection(DavKind::Calendar, "work", "Work");
    env.dav.with(|s| {
        s.collections
            .iter_mut()
            .find(|c| c.path == team)
            .unwrap()
            .read_only = true;
    });
    env.dav.put_item(&personal, "mira.vcf", MIRA_CARD);
    env.dav.put_item(&personal, "list.vcf", LIST_CARD);
    env.dav.put_item(&team, "jonas.vcf", JONAS_CARD);

    assert_eq!(
        sync_contacts_now(&env).await,
        ContactsOutcome::Synced {
            books: 2,
            complete: true
        }
    );
    // Lists are stored and counted with the contacts (round three).
    let sync = env.handle.contacts_sync(env.account.id).await.unwrap();
    assert_eq!(sync.contacts, 3);
    let books = env.handle.address_books().await.unwrap();
    let listed: Vec<(&str, bool, u32)> = books[0]
        .books
        .iter()
        .map(|b| (b.name.as_str(), b.read_only, b.contacts))
        .collect();
    assert_eq!(listed, [("Personal", false, 2), ("Team", true, 1)]);
    assert!(books[0].books.iter().all(|b| b.last_synced_at.is_some()));
    // Nothing was written to the server: only reads.
    assert!(env
        .dav
        .log()
        .iter()
        .all(|l| matches!(l.method.as_str(), "PROPFIND" | "REPORT" | "GET")));
    // The raw cards are kept byte for byte.
    let page = env
        .handle
        .contacts(crate::contacts::ContactQuery {
            text: "mira".into(),
            limit: 10,
            ..crate::contacts::ContactQuery::default()
        })
        .await
        .unwrap();
    let item = page.items[0].id;
    let raw: Vec<Vec<u8>> = env
        .handle
        .dav_items(page.items[0].book, Paging::first(10))
        .await
        .unwrap()
        .into_iter()
        .filter(|i| i.id == item)
        .map(|i| i.raw)
        .collect();
    assert_eq!(raw, [MIRA_CARD.to_vec()]);

    // A change on the server arrives with the next sync.
    env.dav.delete_item(&team, "jonas.vcf");
    sync_contacts_now(&env).await;
    let sync = env.handle.contacts_sync(env.account.id).await.unwrap();
    assert_eq!(sync.contacts, 2, "Mira and the list");
}

#[tokio::test]
async fn a_second_contacts_sync_joins_the_running_one() {
    use crate::contacts::{ContactsOutcome, ContactsSyncState};
    let env = env(DavState::default()).await;
    let personal = env
        .dav
        .add_collection(DavKind::Contacts, "personal", "Personal");
    env.dav.put_item(&personal, "mira.vcf", MIRA_CARD);
    // A slow answer at the start keeps the first sync running.
    env.dav.canned(
        "PROPFIND",
        "/.well-known/carddav",
        Canned {
            delay: Some(Duration::from_millis(500)),
            ..Canned::redirect("/SOGo/dav/")
        },
    );
    let first = env
        .handle
        .sync_contacts(env.account.id, Duration::ZERO)
        .await
        .unwrap();
    assert!(
        matches!(
            first.state,
            ContactsSyncState::Running { finding: true, .. }
        ),
        "{first:?}"
    );
    let second = env
        .handle
        .sync_contacts(env.account.id, Duration::ZERO)
        .await
        .unwrap();
    assert!(matches!(second.state, ContactsSyncState::Running { .. }));
    assert!(matches!(
        contacts_outcome(&env).await,
        ContactsOutcome::Synced { books: 1, .. }
    ));
    let asked = env
        .dav
        .log()
        .iter()
        .filter(|l| l.path == "/.well-known/carddav")
        .count();
    assert_eq!(asked, 1, "one discovery for both requests");
}

#[tokio::test]
async fn contacts_sync_outcomes_are_states() {
    use crate::contacts::ContactsOutcome;
    // No contacts service.
    let none = env(DavState {
        well_known: WellKnown::NotFound,
        sogo: false,
        ..DavState::default()
    })
    .await;
    let ContactsOutcome::NoneFound { tried } = sync_contacts_now(&none).await else {
        panic!("found");
    };
    let urls: Vec<String> = tried.iter().map(|t| t.url.clone()).collect();
    assert_eq!(
        urls,
        [
            format!("{}/.well-known/carddav", none.base()),
            format!("{}/SOGo/dav/", none.base()),
        ]
    );
    // The password refused.
    let refused = env(DavState {
        password: "another password".into(),
        ..DavState::default()
    })
    .await;
    assert_eq!(
        sync_contacts_now(&refused).await,
        ContactsOutcome::SignInRefused
    );
    // Nothing listening.
    let gone = env(DavState::default()).await;
    let port = gone.dav.port;
    let Env {
        dav,
        handle,
        account,
        scope,
        imap,
    } = gone;
    drop(dav);
    let gone = Env {
        dav: FakeDav::start(None, DavState::default()).await,
        handle,
        account,
        scope,
        imap,
    };
    assert_ne!(gone.dav.port, port);
    assert_eq!(
        sync_contacts_now(&gone).await,
        ContactsOutcome::Unavailable {
            reason: DavUnavailable::Unreachable
        }
    );
    // A missing account: not found.
    let err = gone
        .handle
        .sync_contacts(crate::model::AccountId(9_999), Duration::ZERO)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    let err = gone
        .handle
        .contacts_sync(crate::model::AccountId(9_999))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}

// ------------------------------------------------- background contacts sync

/// How many times discovery asked the well-known address.
fn discoveries(env: &Env) -> usize {
    env.dav
        .log()
        .iter()
        .filter(|l| l.path == "/.well-known/carddav")
        .count()
}

#[tokio::test]
async fn a_background_contacts_sync_runs_when_due_and_says_when_it_synced() {
    use crate::contacts::{ContactsBackground, ContactsOutcome};
    let env = env(DavState::default()).await;
    let personal = env
        .dav
        .add_collection(DavKind::Contacts, "personal", "Personal");
    env.dav.put_item(&personal, "mira.vcf", MIRA_CARD);
    let before = env.handle.contacts_sync(env.account.id).await.unwrap();
    assert_eq!((before.last_synced_at, before.running()), (None, false));
    let ran = env
        .handle
        .sync_contacts_in_background(env.account.id)
        .await
        .unwrap();
    assert_eq!(
        ran,
        ContactsBackground::Ran(ContactsOutcome::Synced {
            books: 1,
            complete: true
        })
    );
    let after = env.handle.contacts_sync(env.account.id).await.unwrap();
    assert_eq!(after.contacts, 1);
    assert!(after.last_synced_at.is_some());
    assert!(!after.running() && !after.background);
    // Not again within its interval.
    assert_eq!(
        env.handle
            .sync_contacts_in_background(env.account.id)
            .await
            .unwrap(),
        ContactsBackground::NotDue
    );
    assert_eq!(discoveries(&env), 1);
    // A sync the person asks for always runs.
    assert!(matches!(
        sync_contacts_now(&env).await,
        ContactsOutcome::Synced { .. }
    ));
    assert_eq!(discoveries(&env), 2);
}

#[tokio::test]
async fn a_host_without_contacts_or_refusing_the_password_is_asked_at_most_hourly() {
    use crate::contacts::{ContactsBackground, ContactsOutcome};
    let none = env(DavState {
        well_known: WellKnown::NotFound,
        sogo: false,
        ..DavState::default()
    })
    .await;
    let ran = none
        .handle
        .sync_contacts_in_background(none.account.id)
        .await
        .unwrap();
    assert!(matches!(
        ran,
        ContactsBackground::Ran(ContactsOutcome::NoneFound { .. })
    ));
    let asked = none.dav.log().len();
    for _ in 0..3 {
        assert_eq!(
            none.handle
                .sync_contacts_in_background(none.account.id)
                .await
                .unwrap(),
            ContactsBackground::NotDue
        );
    }
    assert_eq!(none.dav.log().len(), asked, "not asked again");

    // A refused sign-in: an outcome, the saved password kept and unmarked.
    let refused = env(DavState {
        password: "another password".into(),
        ..DavState::default()
    })
    .await;
    assert_eq!(
        refused
            .handle
            .sync_contacts_in_background(refused.account.id)
            .await
            .unwrap(),
        ContactsBackground::Ran(ContactsOutcome::SignInRefused)
    );
    assert_eq!(
        refused
            .handle
            .sync_contacts_in_background(refused.account.id)
            .await
            .unwrap(),
        ContactsBackground::NotDue
    );
    assert_eq!(
        refused
            .handle
            .sync_outcome(refused.account.id)
            .await
            .unwrap(),
        None,
        "nothing recorded against the mail account"
    );
    // The saved password is still there: discovery signs in with it again.
    assert_eq!(
        refused.discover(DavKind::Contacts).await,
        DavDiscovery::SignInRefused
    );
}

#[tokio::test]
async fn a_background_contacts_sync_gives_way_and_a_request_carries_it_on() {
    use crate::contacts::{ContactsBackground, ContactsOutcome, ContactsSyncState};
    let env = env(DavState::default()).await;
    let personal = env
        .dav
        .add_collection(DavKind::Contacts, "personal", "Personal");
    env.dav.put_item(&personal, "mira.vcf", MIRA_CARD);
    let slow = || Canned {
        delay: Some(Duration::from_millis(400)),
        ..Canned::redirect("/SOGo/dav/")
    };
    env.dav.canned("PROPFIND", "/.well-known/carddav", slow());

    // Dropped while it runs (it gave way), nobody asked: back as it was.
    let handle = env.handle.clone();
    let id = env.account.id;
    let background = tokio::spawn(async move { handle.sync_contacts_in_background(id).await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let running = env.handle.contacts_sync(id).await.unwrap();
    assert!(running.running() && running.background, "{running:?}");
    // Background sync never waits for another contacts sync to end.
    assert_eq!(
        env.handle.sync_contacts_in_background(id).await.unwrap(),
        ContactsBackground::Busy
    );
    background.abort();
    let _ = background.await;
    let back = env.handle.contacts_sync(id).await.unwrap();
    assert_eq!(back.state, ContactsSyncState::Idle);
    assert!(!back.background);

    // Asked for meanwhile: the request joins it, and when it gives way the
    // sync goes on by itself to its end.
    env.dav.canned("PROPFIND", "/.well-known/carddav", slow());
    let handle = env.handle.clone();
    let background = tokio::spawn(async move { handle.sync_contacts_in_background(id).await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let joined = env.handle.sync_contacts(id, Duration::ZERO).await.unwrap();
    assert!(joined.running(), "{joined:?}");
    background.abort();
    let _ = background.await;
    assert!(matches!(
        contacts_outcome(&env).await,
        ContactsOutcome::Synced { books: 1, .. }
    ));
    assert_eq!(env.handle.contacts_sync(id).await.unwrap().contacts, 1);

    // A sync asked for holds the owner's turn: background sync stays out.
    env.dav.canned("PROPFIND", "/.well-known/carddav", slow());
    let asked = env.handle.sync_contacts(id, Duration::ZERO).await.unwrap();
    assert!(asked.running() && !asked.background);
    assert_eq!(
        env.handle.sync_contacts_in_background(id).await.unwrap(),
        ContactsBackground::Busy
    );
    contacts_outcome(&env).await;
}

#[tokio::test]
async fn removing_an_account_forgets_its_contacts_sync() {
    let env = env(DavState::default()).await;
    env.dav
        .add_collection(DavKind::Contacts, "personal", "Personal");
    sync_contacts_now(&env).await;
    assert!(env.scope.has_contacts_run(env.account.id));
    env.handle.remove_account(env.account.id).await.unwrap();
    assert!(!env.scope.has_contacts_run(env.account.id));
}

// ------------------------------------------------------------ calendar sync

const STANDUP_ICS: &[u8] = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:standup\r\nDTSTART:20250106T090000Z\r\nDTEND:20250106T091500Z\r\nRRULE:FREQ=DAILY;COUNT=5\r\nSUMMARY:Stand-up\r\nORGANIZER;CN=Mira:mailto:mira@example.com\r\nATTENDEE;PARTSTAT=ACCEPTED:mailto:ada@example.com\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:standup\r\nRECURRENCE-ID:20250108T090000Z\r\nDTSTART:20250108T140000Z\r\nDTEND:20250108T141500Z\r\nSUMMARY:Stand-up (moved)\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
const HOLIDAY_ICS: &[u8] = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:holiday\r\nDTSTART;VALUE=DATE:20250107\r\nSUMMARY:Team Day\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
const TASK_ICS: &[u8] = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:task\r\nSUMMARY:Buy milk\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";

/// The week of 6 January 2025 (UTC).
fn week() -> crate::calendar::EventQuery {
    crate::calendar::EventQuery {
        from: 1_736_121_600,
        to: 1_736_121_600 + 7 * 86_400,
        time_zone: "UTC".into(),
        show_declined: false,
    }
}

/// Waits for the calendar sync of the account to end (at most
/// [`sync_wait`]), and returns how.
async fn calendar_outcome(env: &Env) -> crate::calendar::CalendarOutcome {
    let deadline = std::time::Instant::now() + sync_wait();
    loop {
        let sync = env.handle.calendar_sync(env.account.id).await.unwrap();
        if let crate::calendar::CalendarSyncState::Finished { outcome, .. } = sync.state {
            return outcome;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the calendar sync did not end within {:?}: {:?}",
            sync_wait(),
            sync.state
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Syncs the account's calendars, waiting for the end, and returns how.
async fn sync_calendars_now(env: &Env) -> crate::calendar::CalendarOutcome {
    let sync = env
        .handle
        .sync_calendars(env.account.id, sync_wait())
        .await
        .unwrap();
    match sync.state {
        crate::calendar::CalendarSyncState::Finished { outcome, .. } => outcome,
        other => panic!("not finished within {:?}: {other:?}", sync_wait()),
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn a_calendar_sync_finds_stores_and_answers_ranges() {
    use crate::calendar::{CalendarOutcome, CalendarSyncState};
    let env = env(DavState::default()).await;
    // Nothing before the first sync, and nothing asked yet.
    let before = env.handle.calendars().await.unwrap();
    assert!(!before.found);
    assert_eq!(before.accounts[0].calendars.len(), 0);
    assert_eq!(before.accounts[0].sync.state, CalendarSyncState::Idle);

    let work = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    let team = env.dav.add_collection(DavKind::Calendar, "team", "Team");
    env.dav
        .add_collection(DavKind::Contacts, "personal", "Personal");
    env.dav.with(|s| {
        for c in &mut s.collections {
            if c.path == work {
                c.color = Some("#3366CCFF".into());
            }
            if c.path == team {
                c.read_only = true;
            }
        }
    });
    env.dav.put_item(&work, "standup.ics", STANDUP_ICS);
    env.dav.put_item(&work, "task.ics", TASK_ICS);
    env.dav.put_item(&team, "holiday.ics", HOLIDAY_ICS);

    assert_eq!(
        sync_calendars_now(&env).await,
        CalendarOutcome::Synced {
            calendars: 2,
            complete: true
        }
    );
    let list = env.handle.calendars().await.unwrap();
    assert!(list.found, "asking once is remembered");
    let listed: Vec<(&str, bool, bool, u32)> = list.accounts[0]
        .calendars
        .iter()
        .map(|c| (c.name.as_str(), c.read_only, c.shown, c.events))
        .collect();
    // Shared read-only calendars start hidden, and a hidden calendar is not
    // downloaded; the task is not an event.
    assert_eq!(listed, [("Work", false, true, 1), ("Team", true, false, 0)]);
    assert!(list.accounts[0].calendars[1].last_synced_at.is_none());
    assert!(
        env.dav
            .log()
            .iter()
            .all(|l| !(l.path.starts_with(&team) && l.method != "PROPFIND")),
        "the hidden calendar's items were not asked for"
    );
    let work_cal = &list.accounts[0].calendars[0];
    assert_eq!(work_cal.server_color.as_deref(), Some("#3366cc"));
    assert!((1..=6).contains(&work_cal.color_index));
    assert!(work_cal.last_synced_at.is_some());
    assert_eq!(list.accounts[0].sync.events, 1);
    // Nothing was written to the server: only reads.
    assert!(env
        .dav
        .log()
        .iter()
        .all(|l| matches!(l.method.as_str(), "PROPFIND" | "REPORT" | "GET")));

    // The week: the series with its moved occurrence, the hidden calendar
    // left out.
    let range = env.handle.calendar_events(week()).await.unwrap();
    let got: Vec<(&str, i64)> = range
        .occurrences
        .iter()
        .map(|o| (o.summary.as_str(), o.start))
        .collect();
    assert_eq!(
        got,
        [
            ("Stand-up", 1_736_154_000),
            ("Stand-up", 1_736_240_400),
            ("Stand-up (moved)", 1_736_344_800),
            ("Stand-up", 1_736_413_200),
            ("Stand-up", 1_736_499_600),
        ]
    );
    assert!(!range.truncated);
    let keys: std::collections::BTreeSet<&str> =
        range.occurrences.iter().map(|o| o.key.as_str()).collect();
    assert_eq!(keys.len(), 5, "keys are unique");
    assert!(range.occurrences.iter().all(|o| o.repeats));
    assert_eq!(range.occurrences.iter().filter(|o| o.changed).count(), 1);

    // Showing the shared calendar (and syncing, as the server and the
    // desktop start then) adds its all-day event, first.
    let team_id = list.accounts[0].calendars[1].id;
    let shown = env.handle.set_calendar_shown(team_id, true).await.unwrap();
    assert!(shown.shown);
    assert_eq!(shown.events, 0, "not downloaded yet");
    sync_calendars_now(&env).await;
    let range = env.handle.calendar_events(week()).await.unwrap();
    assert_eq!(range.occurrences[0].summary, "Team Day");
    assert!(range.occurrences[0].all_day);
    assert_eq!(
        range.occurrences[0].start_date.as_deref(),
        Some("2025-01-07")
    );
    assert_eq!(range.occurrences[0].end_date.as_deref(), Some("2025-01-08"));
    assert!(range.occurrences[0].read_only);
    // The choice is kept by WeMailIt: nothing is sent.
    assert!(env
        .dav
        .log()
        .iter()
        .all(|l| matches!(l.method.as_str(), "PROPFIND" | "REPORT" | "GET")));
    // ... and survives the next sync.
    sync_calendars_now(&env).await;
    let list = env.handle.calendars().await.unwrap();
    assert!(list.accounts[0].calendars[1].shown);

    // One event's details.
    let series = range
        .occurrences
        .iter()
        .find(|o| o.summary == "Stand-up")
        .unwrap()
        .event;
    let details = env.handle.calendar_event(series).await.unwrap();
    assert_eq!(details.calendar_name, "Work");
    assert_eq!(details.rule.as_ref().map(|r| r.count), Some(Some(5)));
    assert_eq!(
        details
            .organizer
            .as_ref()
            .and_then(|p| p.address.as_deref()),
        Some("mira@example.com")
    );
    let ada = &details.attendees[0];
    assert_eq!(ada.you, ada.address.as_deref() == Some(USER));

    // A change on the server arrives with the next sync.
    env.dav.delete_item(&work, "standup.ics");
    sync_calendars_now(&env).await;
    let range = env.handle.calendar_events(week()).await.unwrap();
    assert_eq!(range.occurrences.len(), 1, "{range:?}");
    let err = env.handle.calendar_event(series).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}

/// U+0000 from the server (a calendar's name, an event's text and UID, a
/// card's name and address) cannot be stored: it becomes U+FFFD, and the
/// syncs still store everything (`crate::nul_text`).
#[tokio::test]
async fn nul_from_the_server_is_stored_as_a_replacement_character() {
    use crate::calendar::CalendarOutcome;
    use crate::contacts::ContactsOutcome;
    let env = env(DavState::default()).await;
    let work = env.dav.add_collection(DavKind::Calendar, "work", "Wo\0rk");
    env.dav.put_item(
        &work,
        "lunch.ics",
        b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:lu\0nch\r\n\
          DTSTART:20250107T120000Z\r\nDTEND:20250107T130000Z\r\nSUMMARY:Lu\0nch\r\n\
          LOCATION:Caf\0e\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    );
    let book = env
        .dav
        .add_collection(DavKind::Contacts, "personal", "Personal");
    env.dav.put_item(
        &book,
        "nul.vcf",
        b"BEGIN:VCARD\r\nVERSION:4.0\r\nUID:ca\0rd\r\nFN:Ma\0ria\r\n\
          EMAIL:ma\0ria@example.org\r\nEND:VCARD\r\n",
    );

    assert_eq!(
        sync_calendars_now(&env).await,
        CalendarOutcome::Synced {
            calendars: 1,
            complete: true
        }
    );
    let list = env.handle.calendars().await.unwrap();
    assert_eq!(list.accounts[0].calendars[0].name, "Wo\u{FFFD}rk");
    let range = env.handle.calendar_events(week()).await.unwrap();
    assert_eq!(range.occurrences.len(), 1, "{range:?}");
    assert_eq!(range.occurrences[0].summary, "Lu\u{FFFD}nch");
    let details = env
        .handle
        .calendar_event(range.occurrences[0].event)
        .await
        .unwrap();
    assert!(
        format!("{details:?}").contains("Caf\u{FFFD}e"),
        "{details:?}"
    );

    assert_eq!(
        sync_contacts_now(&env).await,
        ContactsOutcome::Synced {
            books: 1,
            complete: true
        }
    );
    let page = env
        .handle
        .contacts(crate::contacts::ContactQuery {
            limit: 10,
            ..crate::contacts::ContactQuery::default()
        })
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1, "{page:?}");
    assert_eq!(page.items[0].name, "Ma\u{FFFD}ria");
    // An address that is not one may be left out; it never holds U+0000.
    let email = page.items[0].email.as_deref();
    assert!(email.is_none_or(|e| !e.contains('\0')), "{email:?}");
}

#[tokio::test]
async fn an_events_query_is_bounded() {
    let env = env(DavState::default()).await;
    for query in [
        crate::calendar::EventQuery {
            to: week().from,
            ..week()
        },
        crate::calendar::EventQuery {
            to: week().from + crate::calendar::MAX_RANGE_SECONDS + 1,
            ..week()
        },
        crate::calendar::EventQuery {
            time_zone: "Mars/Olympus".into(),
            show_declined: false,
            ..week()
        },
        crate::calendar::EventQuery {
            time_zone: "../../etc/passwd".into(),
            show_declined: false,
            ..week()
        },
    ] {
        let err = env.handle.calendar_events(query).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
    }
}

#[tokio::test]
async fn many_endless_series_fill_a_long_range_within_the_caps() {
    use crate::calendar::{MAX_OCCURRENCES_PER_EVENT, MAX_RANGE_SECONDS};
    let env = env(DavState::default()).await;
    let work = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    // Twenty daily series without an end.
    for i in 0..20 {
        let ics = format!(
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:s{i}\r\nDTSTART:20250101T{:02}0000Z\r\nRRULE:FREQ=DAILY\r\nSUMMARY:S{i}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
            i % 24
        );
        env.dav
            .put_item(&work, &format!("s{i}.ics"), ics.as_bytes());
    }
    sync_calendars_now(&env).await;
    let from = 1_735_689_600; // 2025-01-01
    let range = env
        .handle
        .calendar_events(crate::calendar::EventQuery {
            from,
            to: from + MAX_RANGE_SECONDS,
            time_zone: "UTC".into(),
            show_declined: false,
        })
        .await
        .unwrap();
    assert_eq!(range.occurrences.len(), 20 * 62);
    assert!(!range.truncated);
    const { assert!(62 < MAX_OCCURRENCES_PER_EVENT) };
}

#[tokio::test]
async fn a_second_calendar_sync_joins_the_running_one() {
    use crate::calendar::{CalendarOutcome, CalendarSyncState};
    let env = env(DavState::default()).await;
    let work = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    env.dav.put_item(&work, "holiday.ics", HOLIDAY_ICS);
    env.dav.canned(
        "PROPFIND",
        "/.well-known/caldav",
        Canned {
            delay: Some(Duration::from_millis(500)),
            ..Canned::redirect("/SOGo/dav/")
        },
    );
    let first = env
        .handle
        .sync_calendars(env.account.id, Duration::ZERO)
        .await
        .unwrap();
    assert!(
        matches!(
            first.state,
            CalendarSyncState::Running { finding: true, .. }
        ),
        "{first:?}"
    );
    let second = env
        .handle
        .sync_calendars(env.account.id, Duration::ZERO)
        .await
        .unwrap();
    assert!(matches!(second.state, CalendarSyncState::Running { .. }));
    assert!(matches!(
        calendar_outcome(&env).await,
        CalendarOutcome::Synced { calendars: 1, .. }
    ));
    let asked = env
        .dav
        .log()
        .iter()
        .filter(|l| l.path == "/.well-known/caldav")
        .count();
    assert_eq!(asked, 1, "one discovery for both requests");
}

#[tokio::test]
async fn calendar_sync_outcomes_are_states() {
    use crate::calendar::CalendarOutcome;
    let none = env(DavState {
        well_known: WellKnown::NotFound,
        sogo: false,
        ..DavState::default()
    })
    .await;
    let CalendarOutcome::NoneFound { tried } = sync_calendars_now(&none).await else {
        panic!("found");
    };
    let urls: Vec<String> = tried.iter().map(|t| t.url.clone()).collect();
    assert_eq!(
        urls,
        [
            format!("{}/.well-known/caldav", none.base()),
            format!("{}/SOGo/dav/", none.base()),
        ]
    );
    let refused = env(DavState {
        password: "another password".into(),
        ..DavState::default()
    })
    .await;
    assert_eq!(
        sync_calendars_now(&refused).await,
        CalendarOutcome::SignInRefused
    );
    // The password is kept: a refusal for calendars says nothing of mail.
    assert!(refused
        .handle
        .accounts()
        .await
        .unwrap()
        .iter()
        .any(|a| a.id == refused.account.id));
    // A missing account: not found.
    let err = refused
        .handle
        .sync_calendars(crate::model::AccountId(9_999), Duration::ZERO)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    let err = refused
        .handle
        .calendar_sync(crate::model::AccountId(9_999))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn background_calendar_sync_waits_until_calendars_were_asked_for() {
    use crate::calendar::{CalendarBackground, CalendarOutcome};
    let env = env(DavState::default()).await;
    let work = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    env.dav.put_item(&work, "holiday.ics", HOLIDAY_ICS);
    // Never asked: nothing is looked for by itself.
    assert_eq!(
        env.handle
            .sync_calendars_in_background(env.account.id)
            .await
            .unwrap(),
        CalendarBackground::NotAsked
    );
    assert!(env
        .dav
        .log()
        .iter()
        .all(|l| l.path != "/.well-known/caldav"));
    // Asked once (Find Calendars): from then on, when due.
    sync_calendars_now(&env).await;
    assert_eq!(
        env.handle
            .sync_calendars_in_background(env.account.id)
            .await
            .unwrap(),
        CalendarBackground::NotDue
    );
    // A fresh run (a restart) syncs.
    env.scope.forget_calendar_run_for_tests(env.account.id);
    assert_eq!(
        env.handle
            .sync_calendars_in_background(env.account.id)
            .await
            .unwrap(),
        CalendarBackground::Ran(CalendarOutcome::Synced {
            calendars: 1,
            complete: true
        })
    );
    let after = env.handle.calendar_sync(env.account.id).await.unwrap();
    assert!(after.last_synced_at.is_some());
    assert!(!after.running() && !after.background);
}

#[tokio::test]
async fn removing_an_account_forgets_its_calendar_sync_and_events() {
    let env = env(DavState::default()).await;
    let work = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    env.dav.put_item(&work, "holiday.ics", HOLIDAY_ICS);
    sync_calendars_now(&env).await;
    assert!(env.scope.has_calendar_run(env.account.id));
    let range = env.handle.calendar_events(week()).await.unwrap();
    let event = range.occurrences[0].event;
    env.handle.remove_account(env.account.id).await.unwrap();
    assert!(!env.scope.has_calendar_run(env.account.id));
    let err = env.handle.calendar_event(event).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    let counted: i64 = env
        .scope
        .db_for_tests()
        .call(|s| s.count_calendar_events_for_tests())
        .await
        .unwrap();
    assert_eq!(counted, 0);
}

// ------------------------------------------------- calendar sync: review fixes

/// The event ids and keys of the week, by summary.
async fn week_ids(env: &Env) -> Vec<(String, i64, String)> {
    let range = env.handle.calendar_events(week()).await.unwrap();
    range
        .occurrences
        .iter()
        .map(|o| (o.summary.clone(), o.event.0, o.key.clone()))
        .collect()
}

/// How the last calendar sync ended, with the calendars that failed.
async fn finished_with_failed(
    env: &Env,
) -> (
    crate::calendar::CalendarOutcome,
    Vec<crate::model::DavCollectionId>,
) {
    let sync = env.handle.calendar_sync(env.account.id).await.unwrap();
    match sync.state {
        crate::calendar::CalendarSyncState::Finished {
            outcome, failed, ..
        } => (outcome, failed),
        other => panic!("not finished: {other:?}"),
    }
}

#[tokio::test]
async fn an_edited_event_keeps_its_id() {
    let env = env(DavState::default()).await;
    let work = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    env.dav.put_item(&work, "standup.ics", STANDUP_ICS);
    sync_calendars_now(&env).await;
    let before = week_ids(&env).await;
    assert_eq!(before.len(), 5);
    // The same events, retitled and with one more occurrence moved.
    let edited = std::str::from_utf8(STANDUP_ICS)
        .unwrap()
        .replace("SUMMARY:Stand-up\r\n", "SUMMARY:Daily\r\n");
    env.dav.put_item(&work, "standup.ics", edited.as_bytes());
    sync_calendars_now(&env).await;
    let after = week_ids(&env).await;
    assert_eq!(after.len(), 5);
    for (b, a) in before.iter().zip(&after) {
        assert_eq!((b.1, &b.2), (a.1, &a.2), "{b:?} → {a:?}");
    }
    assert!(after.iter().any(|o| o.0 == "Daily"));
    // An event that is gone loses its id.
    let series = before.iter().find(|o| o.0 == "Stand-up").unwrap().1;
    let only_moved = std::str::from_utf8(STANDUP_ICS)
        .unwrap()
        .split("BEGIN:VEVENT\r\n")
        .enumerate()
        .filter(|(i, _)| *i != 1)
        .map(|(_, p)| p)
        .collect::<Vec<_>>()
        .join("BEGIN:VEVENT\r\n");
    env.dav
        .put_item(&work, "standup.ics", only_moved.as_bytes());
    sync_calendars_now(&env).await;
    let err = env
        .handle
        .calendar_event(crate::model::CalendarEventId(series))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    let moved = week_ids(&env).await;
    assert_eq!(moved.len(), 1);
    assert_eq!(
        moved[0].1,
        before.iter().find(|o| o.0 == "Stand-up (moved)").unwrap().1
    );
}

#[tokio::test]
async fn a_calendar_removed_renamed_or_made_read_only_on_the_server() {
    let env = env(DavState::default()).await;
    let work = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    let old = env.dav.add_collection(DavKind::Calendar, "old", "Old");
    env.dav.put_item(&work, "standup.ics", STANDUP_ICS);
    env.dav.put_item(&old, "holiday.ics", HOLIDAY_ICS);
    sync_calendars_now(&env).await;
    let ids = week_ids(&env).await;
    assert_eq!(ids.len(), 6);
    env.dav.with(|s| {
        s.collections.retain(|c| c.path != old);
        for c in &mut s.collections {
            if c.path == work {
                c.name = "Work (renamed)".into();
                c.read_only = true;
            }
        }
    });
    sync_calendars_now(&env).await;
    let list = env.handle.calendars().await.unwrap();
    let cals = &list.accounts[0].calendars;
    assert_eq!(cals.len(), 1, "the removed calendar is gone");
    assert_eq!(cals[0].name, "Work (renamed)");
    assert!(cals[0].read_only);
    assert!(cals[0].shown, "a calendar of one's own stays shown");
    // Its events are still there, with their ids; the removed one's are not
    // shown (kept hidden 30 days, `calendar_gone_tests`).
    let after = week_ids(&env).await;
    assert_eq!(after.len(), 5);
    assert!(after.iter().all(|o| o.0 != "Team Day"));
    for a in &after {
        assert!(ids.iter().any(|b| b.1 == a.1 && b.2 == a.2));
    }
}

#[tokio::test]
async fn an_item_that_becomes_unreadable_drops_its_events_only() {
    let env = env(DavState::default()).await;
    let work = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    env.dav.put_item(&work, "standup.ics", STANDUP_ICS);
    env.dav.put_item(&work, "holiday.ics", HOLIDAY_ICS);
    sync_calendars_now(&env).await;
    assert_eq!(week_ids(&env).await.len(), 6);
    env.dav.put_item(
        &work,
        "standup.ics",
        "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nRRULE:FREQ=WEEKLY;BYDAY=\u{20AC}\r\nDTSTART:2025\u{e9}\r\n"
            .as_bytes(),
    );
    let outcome = sync_calendars_now(&env).await;
    assert!(
        matches!(outcome, crate::calendar::CalendarOutcome::Synced { .. }),
        "{outcome:?}"
    );
    let after = week_ids(&env).await;
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].0, "Team Day");
}

#[tokio::test]
async fn one_failing_calendar_does_not_stop_the_others() {
    use crate::calendar::CalendarOutcome;
    let env = env(DavState::default()).await;
    let bad = env.dav.add_collection(DavKind::Calendar, "bad", "Bad");
    let work = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    env.dav.put_item(&bad, "holiday.ics", HOLIDAY_ICS);
    env.dav.put_item(&work, "standup.ics", STANDUP_ICS);
    env.dav.canned("REPORT", &bad, Canned::status(500));
    env.dav.canned("PROPFIND", &bad, Canned::status(500));
    let outcome = sync_calendars_now(&env).await;
    assert!(
        !matches!(outcome, CalendarOutcome::Synced { .. }),
        "{outcome:?}"
    );
    let (_, failed) = finished_with_failed(&env).await;
    let list = env.handle.calendars().await.unwrap();
    let cals = &list.accounts[0].calendars;
    let bad_id = cals.iter().find(|c| c.name == "Bad").unwrap().id;
    let work_cal = cals.iter().find(|c| c.name == "Work").unwrap();
    assert_eq!(failed, vec![bad_id]);
    // The calendar after it was still synced.
    assert_eq!(work_cal.events, 1);
    assert!(work_cal.last_synced_at.is_some());
    assert_eq!(week_ids(&env).await.len(), 5);
    // Fixed on the server: the next sync is clean.
    env.dav.with(|s| s.canned.clear());
    assert!(matches!(
        sync_calendars_now(&env).await,
        CalendarOutcome::Synced { .. }
    ));
    assert_eq!(finished_with_failed(&env).await.1.len(), 0);
    assert_eq!(week_ids(&env).await.len(), 6);
}

#[tokio::test]
async fn hiding_a_calendar_drops_its_events_and_showing_brings_them_back() {
    let env = env(DavState::default()).await;
    let work = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    env.dav.put_item(&work, "standup.ics", STANDUP_ICS);
    sync_calendars_now(&env).await;
    let list = env.handle.calendars().await.unwrap();
    let work_id = list.accounts[0].calendars[0].id;
    let series = week_ids(&env).await[0].1;

    let hidden = env.handle.set_calendar_shown(work_id, false).await.unwrap();
    assert!(!hidden.shown);
    assert_eq!(hidden.events, 0, "its events are dropped");
    assert!(hidden.last_synced_at.is_none());
    assert_eq!(week_ids(&env).await.len(), 0);
    // Its events cannot be opened either.
    let err = env
        .handle
        .calendar_event(crate::model::CalendarEventId(series))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    // A sync leaves it alone.
    env.dav.clear_log();
    sync_calendars_now(&env).await;
    assert!(env
        .dav
        .log()
        .iter()
        .all(|l| !(l.path.starts_with(&work) && l.method != "PROPFIND")));
    assert_eq!(
        env.handle.calendars().await.unwrap().accounts[0].calendars[0].events,
        0
    );

    // Shown again: the next sync downloads it.
    let shown = env.handle.set_calendar_shown(work_id, true).await.unwrap();
    assert!(shown.shown);
    sync_calendars_now(&env).await;
    let back = week_ids(&env).await;
    assert_eq!(back.len(), 5);
    // Showing one that is shown changes nothing.
    let again = env.handle.set_calendar_shown(work_id, true).await.unwrap();
    assert_eq!(again.events, 1);
}

#[tokio::test]
async fn fallback_colours_follow_the_calendar_not_its_place() {
    let env = env(DavState::default()).await;
    let a = env.dav.add_collection(DavKind::Calendar, "a", "A");
    env.dav.add_collection(DavKind::Calendar, "b", "B");
    env.dav.add_collection(DavKind::Calendar, "c", "C");
    env.dav.with(|s| {
        for c in &mut s.collections {
            c.color = None;
        }
    });
    sync_calendars_now(&env).await;
    let colours = |list: &crate::calendar::CalendarList| -> Vec<(String, u8)> {
        list.accounts[0]
            .calendars
            .iter()
            .map(|c| (c.name.clone(), c.color_index))
            .collect()
    };
    let before = colours(&env.handle.calendars().await.unwrap());
    env.dav.with(|s| s.collections.retain(|c| c.path != a));
    sync_calendars_now(&env).await;
    let after = colours(&env.handle.calendars().await.unwrap());
    assert_eq!(after.len(), 2);
    for c in &after {
        assert!(before.contains(c), "{c:?} kept its colour");
    }
}

#[tokio::test]
async fn removing_the_last_account_forgets_the_calendar_consent() {
    let env = env(DavState::default()).await;
    env.dav.add_collection(DavKind::Calendar, "work", "Work");
    sync_calendars_now(&env).await;
    assert!(env.handle.calendars().await.unwrap().found);
    env.handle.remove_account(env.account.id).await.unwrap();
    assert!(
        !env.handle.calendars().await.unwrap().found,
        "asked again with the next account"
    );
}

#[path = "contacts_write_tests.rs"]
mod contacts_write;

#[path = "contacts_lists_tests.rs"]
mod contacts_lists;

#[path = "contacts_lists_write_tests.rs"]
mod contacts_lists_write;

#[path = "contacts_merge_tests.rs"]
mod contacts_merge;

#[path = "calendar_write_tests.rs"]
mod calendar_write;

#[path = "calendar_search_tests.rs"]
mod calendar_search;

#[path = "calendar_freebusy_tests.rs"]
mod calendar_freebusy;

#[path = "calendar_export_tests.rs"]
mod calendar_export;

#[path = "contacts_gone_tests.rs"]
mod contacts_gone;

#[path = "calendar_gone_tests.rs"]
mod calendar_gone;
