//! Looking up mail settings against a local TLS listener on 127.0.0.1 (no
//! test reaches the internet or a real mail server): the order, what is sent,
//! what is accepted from a file, and every refusal.

use std::net::IpAddr;
use std::sync::Arc;

use super::*;
use crate::calendar_feed::tests::{fetcher, plain, Reply, Site};
use crate::net::FixedDns;

const MAILCOW: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<clientConfig version="1.1">
  <emailProvider id="example.test">
    <domain>example.test</domain>
    <displayName>A provider name WeMailIt never shows</displayName>
    <incomingServer type="imap">
      <hostname>mail.example.test</hostname>
      <port>993</port>
      <socketType>SSL</socketType>
      <username>%EMAILADDRESS%</username>
      <authentication>password-cleartext</authentication>
    </incomingServer>
    <incomingServer type="imap">
      <hostname>mail.example.test</hostname>
      <port>143</port>
      <socketType>STARTTLS</socketType>
      <username>%EMAILADDRESS%</username>
      <authentication>password-cleartext</authentication>
    </incomingServer>
    <incomingServer type="pop3">
      <hostname>mail.example.test</hostname>
      <port>995</port>
      <socketType>SSL</socketType>
      <username>%EMAILADDRESS%</username>
      <authentication>password-cleartext</authentication>
    </incomingServer>
    <outgoingServer type="smtp">
      <hostname>mail.example.test</hostname>
      <port>587</port>
      <socketType>STARTTLS</socketType>
      <username>%EMAILADDRESS%</username>
      <authentication>password-cleartext</authentication>
    </outgoingServer>
  </emailProvider>
</clientConfig>
"#;

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

fn ada() -> LookupAddress {
    lookup_address("ada@example.test").unwrap()
}

/// A file with one IMAP and one SMTP entry, each given as
/// `(host, port, socketType, authentication)`.
fn file(imap: (&str, &str, &str, &str), smtp: (&str, &str, &str, &str), user: &str) -> String {
    let entry = |tag: &str, kind: &str, (host, port, socket, auth): (&str, &str, &str, &str)| {
        format!(
            "<{tag} type=\"{kind}\"><hostname>{host}</hostname><port>{port}</port>\
             <socketType>{socket}</socketType><username>{user}</username>\
             <authentication>{auth}</authentication></{tag}>"
        )
    };
    format!(
        "<clientConfig version=\"1.1\"><emailProvider id=\"x\">{}{}</emailProvider></clientConfig>",
        entry("incomingServer", "imap", imap),
        entry("outgoingServer", "smtp", smtp)
    )
}

const IMAP_OK: (&str, &str, &str, &str) = ("mail.example.test", "993", "SSL", "password-cleartext");
const SMTP_OK: (&str, &str, &str, &str) =
    ("mail.example.test", "587", "STARTTLS", "password-cleartext");

#[test]
fn an_address_is_split_and_its_domain_checked() {
    let a = lookup_address("  Ada.Lovelace@Example.TEST ").unwrap();
    assert_eq!(a.local, "Ada.Lovelace");
    assert_eq!(a.domain, "example.test");
    assert_eq!(a.email, "Ada.Lovelace@example.test");
    // An international domain is looked up in its ASCII form.
    let b = lookup_address("zoe@bücher.example").unwrap();
    assert_eq!(b.domain, "xn--bcher-kva.example");
    for bad in [
        "",
        "ada",
        "@example.test",
        "ada@",
        "a@b@example.test",
        "ada @example.test",
        "ada@example .test",
        "ada@localhost",
        "ada@mail.localhost",
        "ada@intranet",
        "ada@127.0.0.1",
        "ada@[127.0.0.1]",
        "ada@[::1]",
        "ada@2130706433",
        "ada%x@example.test",
        "ada@exa_mple.test",
        "ada@-example.test",
        "ada\n@example.test",
    ] {
        assert_eq!(lookup_address(bad), None, "{bad:?} must be refused");
    }
    let long_local = format!("{}@example.test", "a".repeat(65));
    assert_eq!(lookup_address(&long_local), None);
    let long_domain = format!("ada@{}.test", vec!["a".repeat(60); 4].join("."));
    assert_eq!(lookup_address(&long_domain), None);
}

#[test]
fn the_address_goes_only_to_the_autoconfig_host_and_is_never_shown_in_the_source() {
    let a = ada();
    let first = source_url(SettingsSource::AutoconfigHost, &a, None).unwrap();
    assert_eq!(
        first.as_str(),
        "https://autoconfig.example.test/mail/config-v1.1.xml?emailaddress=ada%40example.test"
    );
    assert_eq!(
        shown_address(&first),
        "https://autoconfig.example.test/mail/config-v1.1.xml"
    );
    let second = source_url(SettingsSource::WellKnown, &a, None).unwrap();
    assert_eq!(
        second.as_str(),
        "https://example.test/.well-known/autoconfig/mail/config-v1.1.xml"
    );
    assert_eq!(second.query(), None);
    assert_eq!(
        SettingsSource::ORDER,
        [SettingsSource::AutoconfigHost, SettingsSource::WellKnown]
    );
}

#[test]
fn a_mailcow_file_gives_imap_with_tls_and_smtp_with_starttls() {
    let (imap, smtp, user, left_out) = read_config(MAILCOW.as_bytes(), &ada()).unwrap();
    assert_eq!(
        imap,
        ServerEndpoint::new("mail.example.test", 993, TransportSecurity::Tls)
    );
    assert_eq!(
        smtp,
        ServerEndpoint::new("mail.example.test", 587, TransportSecurity::StartTls)
    );
    // `%EMAILADDRESS%` is the address itself: no separate login name.
    assert_eq!(user, None);
    // The STARTTLS IMAP entry (TLS is preferred) and POP3.
    assert_eq!(left_out, 2);
}

#[test]
fn tls_from_the_first_byte_is_preferred_over_starttls_whatever_the_order() {
    let both = "<clientConfig><emailProvider>\
         <incomingServer type=\"imap\"><hostname>a.example.test</hostname><port>143</port><socketType>STARTTLS</socketType></incomingServer>\
         <incomingServer type=\"imap\"><hostname>b.example.test</hostname><port>993</port><socketType>ssl</socketType></incomingServer>\
         <outgoingServer type=\"smtp\"><hostname>c.example.test</hostname><port>587</port><socketType>STARTTLS</socketType></outgoingServer>\
         <outgoingServer type=\"smtp\"><hostname>d.example.test</hostname><port>465</port><socketType>SSL</socketType></outgoingServer>\
         </emailProvider></clientConfig>";
    let (imap, smtp, _, left_out) = read_config(both.as_bytes(), &ada()).unwrap();
    assert_eq!(imap.host, "b.example.test");
    assert_eq!(imap.security, TransportSecurity::Tls);
    assert_eq!((smtp.host.as_str(), smtp.port), ("d.example.test", 465));
    assert_eq!(left_out, 2);
    // STARTTLS alone is accepted on 143 and 587.
    let starttls = file(
        ("mail.example.test", "143", "STARTTLS", "password-encrypted"),
        SMTP_OK,
        "%EMAILADDRESS%",
    );
    let (imap, _, _, _) = read_config(starttls.as_bytes(), &ada()).unwrap();
    assert_eq!(
        imap,
        ServerEndpoint::new("mail.example.test", 143, TransportSecurity::StartTls)
    );
}

#[test]
fn unencrypted_unusual_or_passwordless_servers_are_never_offered() {
    for imap in [
        ("mail.example.test", "143", "plain", "password-cleartext"),
        ("mail.example.test", "993", "plain", "password-cleartext"),
        ("mail.example.test", "993", "STARTTLS", "password-cleartext"),
        ("mail.example.test", "143", "SSL", "password-cleartext"),
        ("mail.example.test", "9993", "SSL", "password-cleartext"),
        ("mail.example.test", "993", "TLS", "password-cleartext"),
        ("mail.example.test", "993", "SSL", "OAuth2"),
        ("mail.example.test", "993", "SSL", "GSSAPI"),
        ("mail.example.test", "993", "SSL", "client-IP-address"),
        ("mail.example.test", "0993x", "SSL", "password-cleartext"),
        ("mail.example.test", "99999", "SSL", "password-cleartext"),
    ] {
        let doc = file(imap, SMTP_OK, "%EMAILADDRESS%");
        assert_eq!(
            read_config(doc.as_bytes(), &ada()),
            Err(SourceProblem::NoSecureSettings),
            "{imap:?}"
        );
    }
    for smtp in [
        ("mail.example.test", "25", "plain", "password-cleartext"),
        ("mail.example.test", "25", "STARTTLS", "password-cleartext"),
        ("mail.example.test", "587", "plain", "password-cleartext"),
        ("mail.example.test", "587", "SSL", "password-cleartext"),
        ("mail.example.test", "465", "STARTTLS", "password-cleartext"),
        ("mail.example.test", "587", "STARTTLS", "none"),
    ] {
        let doc = file(IMAP_OK, smtp, "%EMAILADDRESS%");
        assert_eq!(
            read_config(doc.as_bytes(), &ada()),
            Err(SourceProblem::NoSecureSettings),
            "{smtp:?}"
        );
    }
}

#[test]
fn host_names_in_a_file_are_checked_as_data() {
    let long = format!("{}.example.test", vec!["a".repeat(63); 4].join("."));
    for host in [
        "127.0.0.1",
        "[::1]",
        "10.0.0.1",
        "localhost",
        "imap.localhost",
        "intranet",
        "mail example.test",
        "mail_1.example.test",
        "-mail.example.test",
        "mail.example.test/x",
        "https://mail.example.test",
        "%UNKNOWN%.example.test",
        long.as_str(),
        "",
    ] {
        let doc = file((host, "993", "SSL", "password-cleartext"), SMTP_OK, "x");
        assert_eq!(
            read_config(doc.as_bytes(), &ada()),
            Err(SourceProblem::NoSecureSettings),
            "{host:?} must be left out"
        );
    }
    // Upper case and a trailing dot are tidied; the domain placeholder is
    // filled in.
    let doc = file(
        ("IMAP.%EMAILDOMAIN%.", "993", "SSL", "password-cleartext"),
        SMTP_OK,
        "x",
    );
    let (imap, _, _, _) = read_config(doc.as_bytes(), &ada()).unwrap();
    assert_eq!(imap.host, "imap.example.test");
}

#[test]
fn a_login_name_is_kept_only_when_it_is_plain_and_not_the_address() {
    let login = |user: &str| {
        let doc = file(IMAP_OK, SMTP_OK, user);
        read_config(doc.as_bytes(), &ada()).unwrap().2
    };
    assert_eq!(login("%EMAILADDRESS%"), None);
    assert_eq!(login("ADA@example.test"), None);
    assert_eq!(login("%EMAILLOCALPART%").as_deref(), Some("ada"));
    assert_eq!(
        login("%EMAILLOCALPART%.%EMAILDOMAIN%").as_deref(),
        Some("ada.example.test")
    );
    assert_eq!(login("%REALNAME%"), None);
    assert_eq!(login("two words"), None);
    assert_eq!(login("a&#10;b"), None);
    assert_eq!(login(&"x".repeat(MAX_LOGIN_CHARS + 1)), None);
    assert_eq!(login(""), None);
}

#[test]
fn a_file_that_is_not_settings_is_refused_with_no_entity_expanded() {
    let doctype = format!(
        "<?xml version=\"1.0\"?><!DOCTYPE clientConfig [<!ENTITY x SYSTEM \"file:///etc/passwd\">]>{}",
        file(IMAP_OK, SMTP_OK, "&x;")
    );
    let entity = file(("&host;", "993", "SSL", "password-cleartext"), SMTP_OK, "x");
    let other_root = "<html><body>Not here</body></html>".to_owned();
    let no_provider = "<clientConfig version=\"1.1\"></clientConfig>".to_owned();
    let latin1 = format!(
        "<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?>{}",
        file(IMAP_OK, SMTP_OK, "x")
    );
    let deep = format!("{}{}", "<a>".repeat(100), "</a>".repeat(100));
    for doc in [doctype, entity, other_root, no_provider, latin1, deep] {
        assert_eq!(
            read_config(doc.as_bytes(), &ada()),
            Err(SourceProblem::NotSettings),
            "{doc}"
        );
    }
    assert_eq!(
        read_config(b"\xff\xfe<", &ada()),
        Err(SourceProblem::NotSettings)
    );
    assert_eq!(read_config(b"", &ada()), Err(SourceProblem::NotSettings));
}

#[test]
fn only_so_many_servers_of_a_file_are_read() {
    let mut doc = String::from("<clientConfig><emailProvider>");
    for _ in 0..MAX_SERVERS {
        doc.push_str(
            "<incomingServer type=\"imap\"><hostname>a.example.test</hostname>\
             <port>143</port><socketType>plain</socketType></incomingServer>",
        );
    }
    // A usable one after the limit is not read.
    doc.push_str(
        "<incomingServer type=\"imap\"><hostname>b.example.test</hostname>\
         <port>993</port><socketType>SSL</socketType></incomingServer>\
         <outgoingServer type=\"smtp\"><hostname>c.example.test</hostname>\
         <port>587</port><socketType>STARTTLS</socketType></outgoingServer>\
         </emailProvider></clientConfig>",
    );
    assert_eq!(
        read_config(doc.as_bytes(), &ada()),
        Err(SourceProblem::NoSecureSettings)
    );
}

// ------------------------------------------------------------ over the wire

fn dns() -> Arc<FixedDns> {
    let dns = FixedDns::new();
    dns.set("autoconfig.example.test", &[ip("127.0.0.1")]);
    dns.set("example.test", &[ip("127.0.0.1")]);
    dns
}

const FIRST: &str = "/mail/config-v1.1.xml?emailaddress=ada%40example.test";
const SECOND: &str = "/.well-known/autoconfig/mail/config-v1.1.xml";

#[tokio::test]
async fn settings_come_from_the_autoconfig_host_first_with_nothing_but_the_address_sent() {
    let site = Site::start(vec![(FIRST, plain(MAILCOW.as_bytes()))]).await;
    let f = fetcher(&dns(), &site);
    let got = lookup(&f, &ada()).await;
    let found = got.found.expect("settings were expected");
    assert_eq!(found.source, SettingsSource::AutoconfigHost);
    assert_eq!(
        found.source_address,
        format!(
            "https://autoconfig.example.test:{}/mail/config-v1.1.xml",
            site.port
        )
    );
    assert_eq!(found.imap.port, 993);
    assert_eq!(found.smtp.port, 587);
    assert_eq!(found.left_out, 2);
    assert_eq!(got.tried, Vec::<SourceTried>::new());
    let heads = site.heads();
    assert_eq!(heads.len(), 1, "the second source is not asked");
    let head = heads[0].to_ascii_lowercase();
    assert!(head.starts_with(&format!("get {} http/1.1\r\n", FIRST.to_ascii_lowercase())));
    assert!(head.contains(&format!("host: autoconfig.example.test:{}\r\n", site.port)));
    assert!(head.contains("user-agent: wemailit\r\n"));
    for absent in ["cookie", "referer", "authorization", "origin", "password"] {
        assert!(!head.contains(absent), "{absent} must not be sent");
    }
}

#[tokio::test]
async fn the_web_site_is_asked_second_and_without_the_address() {
    let site = Site::start(vec![(SECOND, plain(MAILCOW.as_bytes()))]).await;
    let f = fetcher(&dns(), &site);
    let got = lookup(&f, &ada()).await;
    let found = got.found.expect("settings were expected");
    assert_eq!(found.source, SettingsSource::WellKnown);
    assert_eq!(
        got.tried,
        vec![SourceTried {
            source: SettingsSource::AutoconfigHost,
            problem: SourceProblem::NotPublished,
        }]
    );
    let heads = site.heads();
    assert_eq!(heads.len(), 2);
    assert!(heads[0].contains(FIRST));
    assert!(heads[1].starts_with(&format!("GET {SECOND} HTTP/1.1\r\n")));
    assert!(
        !heads[1].contains("ada"),
        "the address goes to source 1 only"
    );
}

#[tokio::test]
async fn nothing_found_lists_each_source_and_why() {
    let unsafe_only = file(
        ("mail.example.test", "143", "plain", "password-cleartext"),
        ("mail.example.test", "25", "plain", "password-cleartext"),
        "%EMAILADDRESS%",
    );
    let site = Site::start(vec![
        (FIRST, plain(unsafe_only.as_bytes())),
        (SECOND, plain(b"<html>a web page</html>")),
    ])
    .await;
    let f = fetcher(&dns(), &site);
    let got = lookup(&f, &ada()).await;
    assert_eq!(got.found, None);
    assert_eq!(
        got.tried,
        vec![
            SourceTried {
                source: SettingsSource::AutoconfigHost,
                problem: SourceProblem::NoSecureSettings,
            },
            SourceTried {
                source: SettingsSource::WellKnown,
                problem: SourceProblem::NotSettings,
            },
        ]
    );
}

#[tokio::test]
async fn private_and_local_addresses_are_never_contacted_also_after_a_redirect() {
    let site = Site::start(vec![
        (
            FIRST,
            Reply::Raw(
                "302 Found",
                vec![
                    ("Location", "https://private.test/x.xml".to_owned()),
                    ("Content-Length", "0".to_owned()),
                ],
                Vec::new(),
            ),
        ),
        (
            SECOND,
            Reply::Raw(
                "301 Moved Permanently",
                vec![
                    ("Location", format!("http://example.test:{}/x.xml", 0)),
                    ("Content-Length", "0".to_owned()),
                ],
                Vec::new(),
            ),
        ),
    ])
    .await;
    let dns = dns();
    dns.set("private.test", &[ip("192.168.1.20")]);
    let f = fetcher(&dns, &site);
    let got = lookup(&f, &ada()).await;
    assert_eq!(got.found, None);
    assert!(got
        .tried
        .iter()
        .all(|t| t.problem == SourceProblem::Unreachable));
    // Only the two first requests reached the listener.
    assert_eq!(site.heads().len(), 2);

    // A domain whose names resolve to private, loopback-like or metadata
    // addresses is not contacted at all.
    for bad in ["10.0.0.7", "169.254.169.254", "100.64.0.1", "fd00::7"] {
        let dns = FixedDns::new();
        dns.set("autoconfig.example.test", &[ip(bad)]);
        dns.set("example.test", &[ip("93.184.216.34"), ip(bad)]);
        let before = site.heads().len();
        let got = lookup(&fetcher(&dns, &site), &ada()).await;
        assert_eq!(got.found, None, "{bad}");
        assert_eq!(site.heads().len(), before, "{bad} was contacted");
    }
}

#[tokio::test]
async fn an_answer_too_large_is_stopped() {
    let site = Site::start(vec![
        (FIRST, Reply::Stream(MAX_BYTES + 4096)),
        (SECOND, plain(&vec![b' '; MAX_BYTES + 1])),
    ])
    .await;
    let got = lookup(&fetcher(&dns(), &site), &ada()).await;
    assert_eq!(got.found, None);
    assert_eq!(
        got.tried.iter().map(|t| t.problem).collect::<Vec<_>>(),
        vec![SourceProblem::TooLarge, SourceProblem::TooLarge]
    );
}

#[test]
fn every_wire_name_is_stable() {
    assert_eq!(SettingsSource::AutoconfigHost.as_str(), "autoconfig_host");
    assert_eq!(SettingsSource::WellKnown.as_str(), "well_known");
    for (p, name) in [
        (SourceProblem::NotPublished, "not_published"),
        (SourceProblem::Unreachable, "unreachable"),
        (SourceProblem::TimedOut, "timed_out"),
        (SourceProblem::Refused, "refused"),
        (SourceProblem::TooLarge, "too_large"),
        (SourceProblem::NotSettings, "not_settings"),
        (SourceProblem::NoSecureSettings, "no_secure_settings"),
    ] {
        assert_eq!(p.as_str(), name);
        assert_eq!(serde_json::to_value(p).unwrap(), name);
    }
}
