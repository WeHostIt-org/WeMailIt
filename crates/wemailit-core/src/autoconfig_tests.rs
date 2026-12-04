//! Looking up mail settings against a local TLS listener on 127.0.0.1 (no
//! test reaches the internet or a real mail server; suggested hosts are only
//! resolved through a fixed table, never connected to): the order, what is
//! sent, what is accepted from a file, and every refusal.

use std::net::IpAddr;
use std::sync::Arc;

use super::*;
use crate::calendar_feed::tests::{fetcher, plain, Reply, Site};
use crate::net::FixedDns;

/// What a Mailcow is believed to publish (its `autoconfig.php`; not yet
/// compared with a real one): IMAP 993 and 143, POP3 995 and 110, SMTP 465
/// and 587, every login the whole address.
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
    <incomingServer type="pop3">
      <hostname>mail.example.test</hostname>
      <port>110</port>
      <socketType>STARTTLS</socketType>
      <username>%EMAILADDRESS%</username>
      <authentication>password-cleartext</authentication>
    </incomingServer>
    <outgoingServer type="smtp">
      <hostname>mail.example.test</hostname>
      <port>465</port>
      <socketType>SSL</socketType>
      <username>%EMAILADDRESS%</username>
      <authentication>password-cleartext</authentication>
    </outgoingServer>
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

/// A server entry `(host, port, socketType, authentication)`.
type Entry<'a> = (&'a str, &'a str, &'a str, &'a str);

/// A file with one IMAP and one SMTP entry, with their own login names.
fn file_with(imap: Entry<'_>, imap_user: &str, smtp: Entry<'_>, smtp_user: &str) -> String {
    let entry = |tag: &str, kind: &str, (host, port, socket, auth): Entry<'_>, user: &str| {
        format!(
            "<{tag} type=\"{kind}\"><hostname>{host}</hostname><port>{port}</port>\
             <socketType>{socket}</socketType><username>{user}</username>\
             <authentication>{auth}</authentication></{tag}>"
        )
    };
    format!(
        "<clientConfig version=\"1.1\"><emailProvider id=\"x\">{}{}</emailProvider></clientConfig>",
        entry("incomingServer", "imap", imap, imap_user),
        entry("outgoingServer", "smtp", smtp, smtp_user)
    )
}

/// A file with one IMAP and one SMTP entry and one login name for both.
fn file(imap: Entry<'_>, smtp: Entry<'_>, user: &str) -> String {
    file_with(imap, user, smtp, user)
}

const IMAP_OK: Entry<'static> = ("mail.example.test", "993", "SSL", "password-cleartext");
const SMTP_OK: Entry<'static> = ("mail.example.test", "587", "STARTTLS", "password-cleartext");

#[test]
fn an_address_is_split_and_its_domain_checked() {
    let a = lookup_address("  Ada.Lovelace@Example.TEST ").unwrap();
    assert_eq!(a.local, "Ada.Lovelace");
    assert_eq!(a.domain, "example.test");
    assert_eq!(a.email, "Ada.Lovelace@example.test");
    // An international domain is looked up in its ASCII form.
    let b = lookup_address("zoe@bücher.example").unwrap();
    assert_eq!(b.domain, "xn--bcher-kva.example");
    assert!(lookup_address("a.b+tag!#$&'*/=?^_`{|}~-@example.test").is_some());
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
        // The local part is printable ASCII only (it is filled into login
        // names): no letters outside ASCII, no invisible or
        // direction-changing characters.
        "zoë@example.test",
        "ada\u{202e}moc@example.test",
        "a\u{200b}da@example.test",
        "ad\u{0430}@example.test",
    ] {
        assert_eq!(lookup_address(bad), None, "{bad:?} must be refused");
    }
    let long_local = format!("{}@example.test", "a".repeat(65));
    assert_eq!(lookup_address(&long_local), None);
    let long_domain = format!("ada@{}.test", vec!["a".repeat(60); 4].join("."));
    assert_eq!(lookup_address(&long_domain), None);
}

#[test]
fn a_host_is_in_the_domain_only_when_it_is_the_domain_or_below_it() {
    for host in [
        "example.test",
        "EXAMPLE.test",
        "a.example.test",
        "a.b.example.test.",
    ] {
        assert!(in_domain(host, "example.test"), "{host}");
    }
    for host in [
        "badexample.test",
        "example.test.evil",
        "other.test",
        "test",
        "xample.test",
        "",
    ] {
        assert!(!in_domain(host, "example.test"), "{host}");
    }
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
fn a_mailcow_file_gives_imap_993_and_smtp_465_both_with_tls() {
    // Owner's decision D7 (TLS from the first byte preferred) is unchanged:
    // with both SMTP ports listed, 465 is suggested, not 587.
    let got = read_config(MAILCOW.as_bytes(), &ada()).unwrap();
    assert_eq!(
        got.imap,
        ServerEndpoint::new("mail.example.test", 993, TransportSecurity::Tls)
    );
    assert_eq!(
        got.smtp,
        ServerEndpoint::new("mail.example.test", 465, TransportSecurity::Tls)
    );
    // `%EMAILADDRESS%` is the address itself: no separate login name.
    assert_eq!(got.imap_username, None);
    assert_eq!(got.smtp_username, None);
    // Nothing was refused: IMAP 143 and SMTP 587 are usable alternatives,
    // POP3 is another protocol.
    assert_eq!(got.refused, 0);
}

#[test]
fn tls_from_the_first_byte_is_preferred_over_starttls_whatever_the_order() {
    let both = "<clientConfig><emailProvider>\
         <incomingServer type=\"imap\"><hostname>a.example.test</hostname><port>143</port><socketType>STARTTLS</socketType></incomingServer>\
         <incomingServer type=\"imap\"><hostname>b.example.test</hostname><port>993</port><socketType>ssl</socketType></incomingServer>\
         <outgoingServer type=\"smtp\"><hostname>c.example.test</hostname><port>587</port><socketType>STARTTLS</socketType></outgoingServer>\
         <outgoingServer type=\"smtp\"><hostname>d.example.test</hostname><port>465</port><socketType>SSL</socketType></outgoingServer>\
         </emailProvider></clientConfig>";
    let got = read_config(both.as_bytes(), &ada()).unwrap();
    assert_eq!(got.imap.host, "b.example.test");
    assert_eq!(got.imap.security, TransportSecurity::Tls);
    assert_eq!(
        (got.smtp.host.as_str(), got.smtp.port),
        ("d.example.test", 465)
    );
    assert_eq!(got.refused, 0, "alternatives not chosen are not refusals");
    // STARTTLS alone is accepted on 143 and 587.
    let starttls = file(
        ("mail.example.test", "143", "STARTTLS", "password-cleartext"),
        SMTP_OK,
        "%EMAILADDRESS%",
    );
    let got = read_config(starttls.as_bytes(), &ada()).unwrap();
    assert_eq!(
        got.imap,
        ServerEndpoint::new("mail.example.test", 143, TransportSecurity::StartTls)
    );
}

#[test]
fn only_refused_imap_and_smtp_entries_are_counted() {
    let doc = "<clientConfig><emailProvider>\
         <incomingServer type=\"imap\"><hostname>a.example.test</hostname><port>143</port><socketType>plain</socketType></incomingServer>\
         <incomingServer type=\"imap\"><hostname>a.example.test</hostname><port>993</port><socketType>SSL</socketType><authentication>OAuth2</authentication></incomingServer>\
         <incomingServer type=\"imap\"><hostname>a.example.test</hostname><port>993</port><socketType>SSL</socketType></incomingServer>\
         <incomingServer type=\"imap\"><hostname>a.example.test</hostname><port>143</port><socketType>STARTTLS</socketType></incomingServer>\
         <incomingServer type=\"pop3\"><hostname>a.example.test</hostname><port>110</port><socketType>plain</socketType></incomingServer>\
         <outgoingServer type=\"smtp\"><hostname>a.example.test</hostname><port>25</port><socketType>plain</socketType></outgoingServer>\
         <outgoingServer type=\"smtp\"><hostname>a.example.test</hostname><port>587</port><socketType>STARTTLS</socketType></outgoingServer>\
         </emailProvider></clientConfig>";
    let got = read_config(doc.as_bytes(), &ada()).unwrap();
    // IMAP plain, IMAP OAuth2, SMTP 25: three refusals. The usable IMAP
    // 143 not chosen and the POP3 entry are not counted.
    assert_eq!(got.refused, 3);
}

#[test]
fn only_sign_ins_wemailit_can_do_are_accepted() {
    // WeMailIt signs in with PLAIN or LOGIN only (no CRAM-MD5).
    for auth in ["password-cleartext", "plain", "PLAIN"] {
        let doc = file(("mail.example.test", "993", "SSL", auth), SMTP_OK, "x");
        assert!(read_config(doc.as_bytes(), &ada()).is_ok(), "{auth}");
    }
    for auth in ["password-encrypted", "secure", "OAuth2", "NTLM"] {
        let doc = file(("mail.example.test", "993", "SSL", auth), SMTP_OK, "x");
        assert_eq!(
            read_config(doc.as_bytes(), &ada()),
            Err(SourceProblem::NoSecureSettings),
            "{auth}"
        );
    }
    // An entry naming both is usable through the one WeMailIt can do.
    let both = "<clientConfig><emailProvider>\
         <incomingServer type=\"imap\"><hostname>a.example.test</hostname><port>993</port><socketType>SSL</socketType>\
         <authentication>password-encrypted</authentication><authentication>password-cleartext</authentication></incomingServer>\
         <outgoingServer type=\"smtp\"><hostname>a.example.test</hostname><port>587</port><socketType>STARTTLS</socketType></outgoingServer>\
         </emailProvider></clientConfig>";
    assert!(read_config(both.as_bytes(), &ada()).is_ok());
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
fn host_names_in_a_file_are_checked_as_data_and_kept_in_ascii() {
    let long = format!("{}.example.test", vec!["a".repeat(63); 4].join("."));
    for host in [
        "127.0.0.1",
        "[::1]",
        "10.0.0.1",
        "0x7f.1",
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
    assert_eq!(
        read_config(doc.as_bytes(), &ada()).unwrap().imap.host,
        "imap.example.test"
    );
    // An international name is shown in its ASCII form.
    let doc = file(
        ("mail.bücher.example", "993", "SSL", "password-cleartext"),
        SMTP_OK,
        "x",
    );
    assert_eq!(
        read_config(doc.as_bytes(), &ada()).unwrap().imap.host,
        "mail.xn--bcher-kva.example"
    );
}

#[test]
fn a_login_name_is_kept_only_when_it_is_printable_ascii_and_not_the_address() {
    let login = |user: &str| {
        let doc = file(IMAP_OK, SMTP_OK, user);
        read_config(doc.as_bytes(), &ada()).unwrap().imap_username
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
    // Invisible, direction-changing and look-alike characters.
    for odd in [
        "ad\u{200b}a",
        "ada\u{202e}xyz",
        "\u{0430}da",
        "ädä",
        "a\u{a0}da",
    ] {
        assert_eq!(login(odd), None, "{odd:?}");
    }
}

#[test]
fn imap_and_smtp_login_names_are_kept_apart() {
    let doc = file_with(IMAP_OK, "%EMAILADDRESS%", SMTP_OK, "%EMAILLOCALPART%");
    let got = read_config(doc.as_bytes(), &ada()).unwrap();
    assert_eq!(got.imap_username, None, "IMAP signs in with the address");
    assert_eq!(got.smtp_username.as_deref(), Some("ada"));
    let doc = file_with(IMAP_OK, "in-ada", SMTP_OK, "out-ada");
    let got = read_config(doc.as_bytes(), &ada()).unwrap();
    assert_eq!(got.imap_username.as_deref(), Some("in-ada"));
    assert_eq!(got.smtp_username.as_deref(), Some("out-ada"));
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

const PUBLIC: &str = "93.184.216.34";

fn dns() -> Arc<FixedDns> {
    let dns = FixedDns::new();
    dns.set("autoconfig.example.test", &[ip("127.0.0.1")]);
    dns.set("example.test", &[ip("127.0.0.1")]);
    dns.set("other.test", &[ip("127.0.0.1")]);
    // Suggested hosts are only resolved (for the host check), never
    // connected to.
    dns.set("mail.example.test", &[ip(PUBLIC)]);
    dns
}

const FIRST: &str = "/mail/config-v1.1.xml?emailaddress=ada%40example.test";
const SECOND: &str = "/.well-known/autoconfig/mail/config-v1.1.xml";

fn moved(to: String) -> Reply {
    Reply::Raw(
        "302 Found",
        vec![("Location", to), ("Content-Length", "0".to_owned())],
        Vec::new(),
    )
}

fn status(line: &'static str) -> Reply {
    Reply::Raw(line, vec![("Content-Length", "0".to_owned())], Vec::new())
}

fn problems(got: &MailSettingsLookup) -> Vec<SourceProblem> {
    got.tried.iter().map(|t| t.problem).collect()
}

#[tokio::test]
async fn settings_come_from_the_autoconfig_host_first_with_nothing_but_the_address_sent() {
    let site = Site::start(vec![(FIRST, plain(MAILCOW.as_bytes()))]).await;
    let f = fetcher(&dns(), &site);
    let got = lookup(&f, &ada(), true).await;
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
    assert_eq!(found.smtp.port, 465);
    assert_eq!(found.refused, 0);
    let public_here = HostCheck {
        place: HostPlace::InDomain,
        addresses: HostAddresses::Public,
    };
    assert_eq!(found.imap_host, public_here);
    assert_eq!(found.smtp_host, public_here);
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
async fn a_lookup_is_counted_in_the_budget_of_the_site_it_asks() {
    // One request to a host in the window: the first lookup takes it, so
    // the next one does not ask that host again: busy.
    let site = Site::start(vec![(FIRST, plain(MAILCOW.as_bytes()))]).await;
    let f = fetcher(&dns(), &site).with_site_limits(crate::calendar_feed::SiteLimits {
        host_per_window: 1,
        ..crate::calendar_feed::SiteLimits::default()
    });
    assert!(lookup_as(&f, "ada", &ada(), true).await.found.is_some());
    let got = lookup_as(&f, "ben", &ada(), true).await;
    assert_eq!(
        got.tried.first(),
        Some(&SourceTried {
            source: SettingsSource::AutoconfigHost,
            problem: SourceProblem::Busy,
        })
    );
    let heads = site.heads();
    assert_eq!(heads.iter().filter(|h| h.contains(FIRST)).count(), 1);
}

#[tokio::test]
async fn a_busy_provider_source_never_hands_the_lookup_to_the_web_site() {
    // Security recheck N3: the web site has settings of its own, but the
    // provider's source being busy stops the lookup there.
    let site = Site::start(vec![
        (FIRST, plain(MAILCOW.as_bytes())),
        (SECOND, plain(MAILCOW.as_bytes())),
    ])
    .await;
    let f = fetcher(&dns(), &site).with_site_limits(crate::calendar_feed::SiteLimits {
        host_per_window: 1,
        ..crate::calendar_feed::SiteLimits::default()
    });
    assert!(lookup_as(&f, "ada", &ada(), true).await.found.is_some());
    let got = lookup_as(&f, "ben", &ada(), true).await;
    assert_eq!(got.found, None);
    assert_eq!(
        got.tried,
        vec![SourceTried {
            source: SettingsSource::AutoconfigHost,
            problem: SourceProblem::Busy,
        }]
    );
    assert!(
        !site.heads().iter().any(|h| h.contains(SECOND)),
        "the web site is never asked"
    );
}

#[tokio::test]
async fn a_site_that_asked_to_wait_is_busy_for_the_next_lookup() {
    let wait = || {
        Reply::Raw(
            "429 Too Many Requests",
            vec![
                ("Retry-After", "120".to_owned()),
                ("Content-Length", "0".to_owned()),
            ],
            Vec::new(),
        )
    };
    let site = Site::start(vec![(FIRST, wait()), (SECOND, wait())]).await;
    let f = fetcher(&dns(), &site);
    let got = lookup_as(&f, "ada", &ada(), true).await;
    assert_eq!(
        problems(&got),
        vec![SourceProblem::Busy],
        "asked to wait: busy, never unreachable, and the lookup stops"
    );
    assert_eq!(site.heads().len(), 1);
    // The host is held for this person now: nothing is asked.
    let again = lookup_as(&f, "ada", &ada(), true).await;
    assert_eq!(problems(&again), vec![SourceProblem::Busy]);
    assert_eq!(site.heads().len(), 1);
}

#[tokio::test]
async fn the_web_site_is_asked_second_and_without_the_address() {
    let site = Site::start(vec![(SECOND, plain(MAILCOW.as_bytes()))]).await;
    let f = fetcher(&dns(), &site);
    let got = lookup(&f, &ada(), true).await;
    let found = got.found.expect("settings were expected");
    assert_eq!(found.source, SettingsSource::WellKnown);
    assert_eq!(
        found.source_address,
        format!("https://example.test:{}{SECOND}", site.port)
    );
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
async fn the_web_site_is_asked_when_the_autoconfig_host_is_not_there() {
    // A name that does not exist, a server error, no answer in time, or a
    // page that is not a settings file: the provider did not answer.
    let silent_rules = crate::remote_images::Rules {
        head: std::time::Duration::from_secs(30),
        ..crate::remote_images::Rules::default()
    };
    let cases: Vec<(Option<Reply>, SourceProblem)> = vec![
        (None, SourceProblem::Unreachable),
        (
            Some(status("500 Internal Server Error")),
            SourceProblem::Refused,
        ),
        (Some(Reply::Silent), SourceProblem::TimedOut),
        (
            Some(plain(b"<html>parked</html>")),
            SourceProblem::NotSettings,
        ),
    ];
    for (reply, problem) in cases {
        let site = Site::start(vec![(SECOND, plain(MAILCOW.as_bytes()))]).await;
        let dns = dns();
        match reply {
            Some(r) => site.set(FIRST, r),
            // No such host: `autoconfig.example.test` has no address.
            None => dns.set("autoconfig.example.test", &[]),
        }
        let f = fetcher(&dns, &site).with_limits(
            silent_rules,
            std::time::Duration::from_secs(1),
            crate::calendar_feed::MAX_BYTES,
        );
        let started = std::time::Instant::now();
        let got = lookup(&f, &ada(), true).await;
        assert_eq!(problems(&got), vec![problem]);
        let found = got.found.expect("the web site's settings");
        assert_eq!(found.source, SettingsSource::WellKnown, "{problem:?}");
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }
}

#[tokio::test]
async fn an_unusable_answer_from_the_autoconfig_host_stops_the_lookup() {
    let unsafe_only = file(
        ("mail.example.test", "143", "plain", "password-cleartext"),
        ("mail.example.test", "25", "plain", "password-cleartext"),
        "%EMAILADDRESS%",
    );
    let site = Site::start(vec![
        (FIRST, plain(unsafe_only.as_bytes())),
        (SECOND, plain(MAILCOW.as_bytes())),
    ])
    .await;
    let f = fetcher(&dns(), &site);
    let got = lookup(&f, &ada(), true).await;
    assert_eq!(
        got.found, None,
        "the web site does not overrule the provider"
    );
    assert_eq!(
        got.tried,
        vec![SourceTried {
            source: SettingsSource::AutoconfigHost,
            problem: SourceProblem::NoSecureSettings,
        }]
    );
    assert_eq!(site.heads().len(), 1, "the web site was not asked");
}

#[tokio::test]
async fn nothing_found_lists_each_source_and_why() {
    let site = Site::start(vec![(SECOND, plain(b"<html>a web page</html>"))]).await;
    let got = lookup(&fetcher(&dns(), &site), &ada(), true).await;
    assert_eq!(got.found, None);
    assert_eq!(
        got.tried,
        vec![
            SourceTried {
                source: SettingsSource::AutoconfigHost,
                problem: SourceProblem::NotPublished,
            },
            SourceTried {
                source: SettingsSource::WellKnown,
                problem: SourceProblem::NotSettings,
            },
        ]
    );
}

#[tokio::test]
async fn a_redirect_within_the_domain_is_followed_and_shown_as_the_source() {
    let site = Site::start(vec![("/settings.xml", plain(MAILCOW.as_bytes()))]).await;
    site.set(
        FIRST,
        moved(format!("https://example.test:{}/settings.xml", site.port)),
    );
    let got = lookup(&fetcher(&dns(), &site), &ada(), true).await;
    let found = got.found.expect("settings were expected");
    assert_eq!(found.source, SettingsSource::AutoconfigHost);
    assert_eq!(
        found.source_address,
        format!("https://example.test:{}/settings.xml", site.port),
        "the address that answered, not the one first asked"
    );
    let heads = site.heads();
    assert_eq!(heads.len(), 2);
    assert!(heads[1].starts_with("GET /settings.xml HTTP/1.1\r\n"));
    assert!(!heads[1].contains("ada"), "a redirect does not forward it");
}

#[tokio::test]
async fn a_redirect_out_of_the_domain_is_not_followed() {
    let site = Site::start(vec![
        ("/x.xml", plain(MAILCOW.as_bytes())),
        (SECOND, plain(MAILCOW.as_bytes())),
    ])
    .await;
    site.set(
        FIRST,
        moved(format!("https://other.test:{}/x.xml", site.port)),
    );
    let got = lookup(&fetcher(&dns(), &site), &ada(), true).await;
    assert_eq!(got.found, None);
    assert_eq!(problems(&got), vec![SourceProblem::RedirectedElsewhere]);
    let heads = site.heads();
    assert_eq!(heads.len(), 1, "neither other.test nor the web site asked");
    // A look-alike that only ends with the domain's letters is elsewhere.
    let site = Site::start(vec![(SECOND, plain(MAILCOW.as_bytes()))]).await;
    site.set(
        FIRST,
        moved(format!("https://badexample.test:{}/x.xml", site.port)),
    );
    let got = lookup(&fetcher(&dns(), &site), &ada(), true).await;
    assert_eq!(problems(&got), vec![SourceProblem::RedirectedElsewhere]);
}

#[tokio::test]
async fn private_and_local_addresses_are_never_contacted_also_after_a_redirect() {
    let site = Site::start(vec![]).await;
    let port = site.port;
    // Within the domain, but resolving to a private address; then a
    // redirect to plain `http`.
    site.set(
        FIRST,
        moved(format!("https://private.example.test:{port}/x.xml")),
    );
    site.set(SECOND, moved(format!("http://example.test:{port}/x.xml")));
    let dns = dns();
    dns.set("private.example.test", &[ip("192.168.1.20")]);
    let got = lookup(&fetcher(&dns, &site), &ada(), true).await;
    assert_eq!(got.found, None);
    assert_eq!(
        problems(&got),
        vec![SourceProblem::Unreachable, SourceProblem::Unreachable]
    );
    assert_eq!(site.heads().len(), 2, "only the two first requests arrived");
}

#[tokio::test]
async fn one_refused_address_among_good_ones_refuses_the_name() {
    let site = Site::start(vec![
        (FIRST, plain(MAILCOW.as_bytes())),
        (SECOND, plain(MAILCOW.as_bytes())),
    ])
    .await;
    // The control: the listener's own address alone is reached.
    assert!(lookup(&fetcher(&dns(), &site), &ada(), true)
        .await
        .found
        .is_some());
    assert_eq!(site.heads().len(), 1);
    // The same good address next to one the operator denies: both names
    // could reach the listener, and the address check alone stops them.
    let deny = crate::net::PictureDenyList::parse("127.0.0.2").unwrap();
    let dns = dns();
    dns.set(
        "autoconfig.example.test",
        &[ip("127.0.0.1"), ip("127.0.0.2")],
    );
    dns.set("example.test", &[ip("127.0.0.2"), ip("127.0.0.1")]);
    let got = lookup(&fetcher(&dns, &site).with_deny(deny), &ada(), true).await;
    assert_eq!(got.found, None);
    assert_eq!(
        problems(&got),
        vec![SourceProblem::Unreachable, SourceProblem::Unreachable]
    );
    assert_eq!(site.heads().len(), 1, "nothing more was asked");
    // Private, metadata, shared and local addresses next to the good one.
    for bad in ["10.0.0.7", "169.254.169.254", "100.64.0.1", "fd00::7"] {
        let dns = self::dns();
        dns.set("autoconfig.example.test", &[ip("127.0.0.1"), ip(bad)]);
        dns.set("example.test", &[ip(bad), ip("127.0.0.1")]);
        let got = lookup(&fetcher(&dns, &site), &ada(), true).await;
        assert_eq!(
            problems(&got),
            vec![SourceProblem::Unreachable, SourceProblem::Unreachable],
            "{bad}"
        );
        assert_eq!(site.heads().len(), 1, "{bad} let a request through");
    }
}

#[tokio::test]
async fn a_suggested_host_that_is_not_public_is_dropped_on_the_server_and_flagged_on_the_desktop() {
    let site = Site::start(vec![
        (FIRST, plain(MAILCOW.as_bytes())),
        (SECOND, plain(MAILCOW.as_bytes())),
    ])
    .await;
    let dns = dns();
    dns.set("mail.example.test", &[ip(PUBLIC), ip("192.168.1.20")]);
    let f = fetcher(&dns, &site);

    let on_server = lookup(&f, &ada(), true).await;
    assert_eq!(on_server.found, None);
    assert_eq!(problems(&on_server), vec![SourceProblem::ServerNotPublic]);
    assert_eq!(site.heads().len(), 1, "the web site does not overrule it");

    let on_desktop = lookup(&f, &ada(), false).await;
    let found = on_desktop.found.expect("kept, and flagged");
    assert_eq!(
        found.imap_host,
        HostCheck {
            place: HostPlace::InDomain,
            addresses: HostAddresses::NotPublic,
        }
    );
    assert_eq!(found.smtp_host.addresses, HostAddresses::NotPublic);

    // The operator's deny list counts as not public too.
    dns.set("mail.example.test", &[ip(PUBLIC)]);
    let denied = fetcher(&dns, &site)
        .with_deny(crate::net::PictureDenyList::parse("93.184.216.0/24").unwrap());
    assert_eq!(
        problems(&lookup(&denied, &ada(), true).await),
        vec![SourceProblem::ServerNotPublic]
    );
}

#[tokio::test]
async fn each_suggested_host_says_whether_it_is_in_the_domain_and_what_it_resolves_to() {
    let doc = file_with(
        ("imap.mail-host.test", "993", "SSL", "password-cleartext"),
        "%EMAILADDRESS%",
        ("smtp.example.test", "465", "SSL", "password-cleartext"),
        "%EMAILADDRESS%",
    );
    let site = Site::start(vec![(FIRST, plain(doc.as_bytes()))]).await;
    let dns = dns();
    dns.set("imap.mail-host.test", &[ip(PUBLIC)]);
    // `smtp.example.test` has no address.
    let found = lookup(&fetcher(&dns, &site), &ada(), true)
        .await
        .found
        .expect("settings were expected");
    assert_eq!(
        found.imap_host,
        HostCheck {
            place: HostPlace::Elsewhere,
            addresses: HostAddresses::Public,
        }
    );
    assert_eq!(
        found.smtp_host,
        HostCheck {
            place: HostPlace::InDomain,
            addresses: HostAddresses::NotFound,
        }
    );
}

#[tokio::test]
async fn an_answer_too_large_is_stopped() {
    let site = Site::start(vec![
        (FIRST, Reply::Stream(MAX_BYTES + 4096)),
        (SECOND, plain(&vec![b' '; MAX_BYTES + 1])),
    ])
    .await;
    let got = lookup(&fetcher(&dns(), &site), &ada(), true).await;
    assert_eq!(got.found, None);
    assert_eq!(
        problems(&got),
        vec![SourceProblem::TooLarge, SourceProblem::TooLarge]
    );
}

#[test]
fn every_wire_name_is_stable() {
    assert_eq!(SettingsSource::AutoconfigHost.as_str(), "autoconfig_host");
    assert_eq!(SettingsSource::WellKnown.as_str(), "well_known");
    for (p, name, next) in [
        (SourceProblem::NotPublished, "not_published", true),
        (SourceProblem::Unreachable, "unreachable", true),
        (SourceProblem::TimedOut, "timed_out", true),
        (SourceProblem::Refused, "refused", true),
        (SourceProblem::TooLarge, "too_large", true),
        (SourceProblem::NotSettings, "not_settings", true),
        (SourceProblem::NoSecureSettings, "no_secure_settings", false),
        (
            SourceProblem::RedirectedElsewhere,
            "redirected_elsewhere",
            false,
        ),
        (SourceProblem::ServerNotPublic, "server_not_public", false),
        (SourceProblem::Busy, "busy", false),
    ] {
        assert_eq!(p.as_str(), name);
        assert_eq!(serde_json::to_value(p).unwrap(), name);
        assert_eq!(p.asks_next(), next, "{name}");
    }
    for (v, name) in [
        (serde_json::to_value(HostPlace::InDomain), "in_domain"),
        (serde_json::to_value(HostPlace::Elsewhere), "elsewhere"),
        (serde_json::to_value(HostAddresses::Public), "public"),
        (serde_json::to_value(HostAddresses::NotPublic), "not_public"),
        (serde_json::to_value(HostAddresses::NotFound), "not_found"),
    ] {
        assert_eq!(v.unwrap(), name);
    }
}
