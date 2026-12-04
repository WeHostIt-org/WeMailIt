//! Fetching subscribed calendars against a local TLS listener (no test
//! reaches the internet): what is sent, and every refusal of decision 12.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use super::*;
use crate::net::FixedDns;

const CAL: &[u8] = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:a\r\n\
DTSTART;VALUE=DATE:20271225\r\nSUMMARY:Christmas Day\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

/// What the listener answers, by request path.
#[derive(Clone)]
pub(crate) enum Reply {
    /// Status line, extra headers, body; the connection then closes.
    Raw(&'static str, Vec<(&'static str, String)>, Vec<u8>),
    /// Accepts and never answers.
    Silent,
    /// A `200` head without a length, then `.0` bytes.
    Stream(usize),
}

/// A `200` with the body and no version (never answered `304`).
pub(crate) fn plain(body: &[u8]) -> Reply {
    Reply::Raw(
        "200 OK",
        vec![("Content-Length", body.len().to_string())],
        body.to_vec(),
    )
}

pub(crate) fn ok(body: &[u8]) -> Reply {
    Reply::Raw(
        "200 OK",
        vec![
            ("Content-Length", body.len().to_string()),
            ("Content-Type", "text/calendar".into()),
            ("ETag", "\"v1\"".into()),
            ("Last-Modified", "Mon, 29 Nov 2027 10:00:00 GMT".into()),
        ],
        body.to_vec(),
    )
}

fn moved(to: &str) -> Reply {
    Reply::Raw(
        "302 Found",
        vec![("Location", to.to_owned()), ("Content-Length", "0".into())],
        Vec::new(),
    )
}

/// A local HTTPS listener on 127.0.0.1 with a certificate for `feed.test`,
/// `other.test`, `example.test` and `autoconfig.example.test` (and names
/// that resolve to refused addresses), answering by path and recording every
/// request head.
pub(crate) struct Site {
    pub(crate) port: u16,
    heads: Arc<Mutex<Vec<String>>>,
    replies: Arc<Mutex<HashMap<String, Reply>>>,
    client: Arc<rustls::ClientConfig>,
}

impl Site {
    #[allow(clippy::too_many_lines)] // the whole fake site: TLS, heads and replies
    pub(crate) async fn start(replies: Vec<(&'static str, Reply)>) -> Self {
        let cert = crate::imap::fake::TestCert::new(&[
            "feed.test",
            "other.test",
            "private.test",
            "meta.test",
            "10.0.0.1",
            // Mail settings lookups (`crate::autoconfig`).
            "example.test",
            "autoconfig.example.test",
        ]);
        let client = crate::tls::config_with_roots(vec![cert.cert.clone()]).unwrap();
        let acceptor = TlsAcceptor::from(cert.server_config.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let heads = Arc::new(Mutex::new(Vec::new()));
        let replies: Arc<Mutex<HashMap<String, Reply>>> = Arc::new(Mutex::new(
            replies
                .into_iter()
                .map(|(p, r)| (p.to_owned(), r))
                .collect(),
        ));
        let table = Arc::clone(&replies);
        let seen = Arc::clone(&heads);
        tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    return;
                };
                let acceptor = acceptor.clone();
                let replies = Arc::clone(&table);
                let seen = Arc::clone(&seen);
                tokio::spawn(async move {
                    let Ok(mut socket) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let mut head = Vec::new();
                    let mut buf = [0u8; 1024];
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => head.extend_from_slice(&buf[..n]),
                        }
                    }
                    let head = String::from_utf8_lossy(&head).into_owned();
                    let path = head
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or_default()
                        .to_owned();
                    seen.lock().unwrap().push(head.clone());
                    let reply = if head.contains("If-None-Match: \"v1\"")
                        || head.contains("if-none-match: \"v1\"")
                    {
                        Some(Reply::Raw("304 Not Modified", Vec::new(), Vec::new()))
                    } else {
                        replies.lock().unwrap().get(path.as_str()).cloned()
                    };
                    match reply {
                        Some(Reply::Silent) => {
                            tokio::time::sleep(Duration::from_secs(60)).await;
                        }
                        Some(Reply::Stream(n)) => {
                            let _ = socket
                                .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
                                .await;
                            let chunk = vec![b'x'; 1024];
                            let mut sent = 0;
                            while sent < n {
                                if socket.write_all(&chunk).await.is_err() {
                                    return;
                                }
                                sent += chunk.len();
                            }
                            let _ = socket.shutdown().await;
                        }
                        Some(Reply::Raw(status, headers, body)) => {
                            let mut out = format!("HTTP/1.1 {status}\r\nConnection: close\r\n");
                            for (name, value) in headers {
                                for part in [name, ": ", value.as_str(), "\r\n"] {
                                    out.push_str(part);
                                }
                            }
                            out.push_str("\r\n");
                            let _ = socket.write_all(out.as_bytes()).await;
                            let _ = socket.write_all(&body).await;
                            let _ = socket.shutdown().await;
                        }
                        None => {
                            let _ = socket
                                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await;
                            let _ = socket.shutdown().await;
                        }
                    }
                });
            }
        });
        Self {
            port,
            heads,
            replies,
            client,
        }
    }

    pub(crate) fn set(&self, path: &str, reply: Reply) {
        self.replies.lock().unwrap().insert(path.to_owned(), reply);
    }

    fn url(&self, host: &str, path: &str) -> url::Url {
        url::Url::parse(&format!("https://{host}:{}{path}", self.port)).unwrap()
    }

    pub(crate) fn heads(&self) -> Vec<String> {
        self.heads.lock().unwrap().clone()
    }
}

/// A fetcher whose names resolve through `dns`, allowed to reach the
/// listener's loopback port only, trusting its certificate.
pub(crate) fn fetcher(dns: &Arc<FixedDns>, site: &Site) -> FeedFetcher {
    FeedFetcher::for_tests(
        Some(site.client.clone()),
        Resolver::Fixed(Arc::clone(dns)),
        Some(site.port),
    )
}

pub(crate) fn dns() -> Arc<FixedDns> {
    let dns = FixedDns::new();
    dns.set("feed.test", &[ip("127.0.0.1")]);
    dns.set("other.test", &[ip("127.0.0.1")]);
    dns.set("private.test", &[ip("192.168.1.20")]);
    dns
}

#[test]
fn only_public_addresses_on_port_443_are_fetched_from() {
    let production = FeedFetcher::default();
    for addr in [
        "127.0.0.1",
        "10.0.0.1",
        "172.16.0.1",
        "192.168.1.20",
        "169.254.1.1",
        "169.254.169.254",
        "100.100.100.200",
        "168.63.129.16",
        "100.64.0.1",
        "0.0.0.0",
        "224.0.0.1",
        "::1",
        "fe80::1",
        "fd00:ec2::254",
        "::ffff:127.0.0.1",
        "64:ff9b::a9fe:a9fe",
    ] {
        assert!(
            !production.address_allowed(ip(addr), 443),
            "{addr} must be refused"
        );
        assert!(!public_address(ip(addr)), "{addr}");
    }
    assert!(production.address_allowed(ip("93.184.216.34"), 443));
    assert!(!production.address_allowed(ip("93.184.216.34"), 80));
    assert!(!production.address_allowed(ip("93.184.216.34"), 8443));
    assert!(!production.port_allowed(80));
    assert!(production.port_allowed(443));
    let denied = FeedFetcher::default()
        .with_deny(crate::net::PictureDenyList::parse("93.184.216.0/24").unwrap());
    assert!(!denied.address_allowed(ip("93.184.216.34"), 443));
}

#[tokio::test]
async fn a_calendar_is_fetched_over_https_with_nothing_that_identifies_anyone() {
    let site = Site::start(vec![("/uk.ics?key=secret", ok(CAL))]).await;
    let f = fetcher(&dns(), &site);
    let got = f
        .fetch(
            &site.url("feed.test", "/uk.ics?key=secret"),
            &Validators::default(),
        )
        .await
        .unwrap();
    let Fetched::Body(bytes, v) = got else {
        panic!("a body was expected");
    };
    assert_eq!(bytes, CAL);
    assert_eq!(v.etag.as_deref(), Some("\"v1\""));
    assert_eq!(
        v.last_modified.as_deref(),
        Some("Mon, 29 Nov 2027 10:00:00 GMT")
    );
    let heads = site.heads();
    assert_eq!(heads.len(), 1);
    let head = heads[0].to_ascii_lowercase();
    assert!(head.starts_with("get /uk.ics?key=secret http/1.1\r\n"));
    assert!(head.contains("user-agent: wemailit\r\n"));
    for absent in [
        "cookie",
        "referer",
        "authorization",
        "if-none-match",
        "origin",
    ] {
        assert!(!head.contains(absent), "{absent} must not be sent");
    }
    // The version is sent back: an unchanged calendar is not sent again.
    let again = f
        .fetch(&site.url("feed.test", "/uk.ics?key=secret"), &v)
        .await
        .unwrap();
    assert_eq!(again, Fetched::NotModified);
}

#[tokio::test]
async fn a_name_that_resolves_to_a_private_or_metadata_address_is_refused() {
    let site = Site::start(vec![("/a.ics", ok(CAL))]).await;
    let dns = dns();
    dns.set("mixed.test", &[ip("127.0.0.1"), ip("10.0.0.1")]);
    dns.set("meta.test", &[ip("169.254.169.254")]);
    dns.set("link.test", &[ip("fe80::1")]);
    dns.set("cgnat.test", &[ip("100.64.0.1")]);
    let f = fetcher(&dns, &site);
    for host in [
        "private.test",
        "mixed.test",
        "meta.test",
        "link.test",
        "cgnat.test",
    ] {
        assert_eq!(
            f.fetch(&site.url(host, "/a.ics"), &Validators::default())
                .await,
            // Security review L1: a name is never said to be private (no
            // oracle on internal names); the same answer as no answer.
            Err(FeedProblem::Unreachable),
            "{host}"
        );
    }
    // Loopback on the standard port (no test exception there).
    let loopback = url::Url::parse("https://feed.test/a.ics").unwrap();
    assert_eq!(
        f.fetch(&loopback, &Validators::default()).await,
        Err(FeedProblem::Unreachable)
    );
    assert!(site.heads().is_empty(), "no site was asked");
}

#[tokio::test]
async fn the_operators_deny_list_refuses_too() {
    let site = Site::start(vec![("/a.ics", ok(CAL))]).await;
    let f =
        fetcher(&dns(), &site).with_deny(crate::net::PictureDenyList::parse("127.0.0.1").unwrap());
    assert_eq!(
        f.fetch(&site.url("feed.test", "/a.ics"), &Validators::default())
            .await,
        Err(FeedProblem::Unreachable)
    );
    assert_eq!(site.heads(), Vec::<String>::new());
}

#[tokio::test]
async fn http_other_ports_and_credentials_are_refused_without_asking() {
    let site = Site::start(vec![("/a.ics", ok(CAL))]).await;
    let f = fetcher(&dns(), &site);
    let cases = [
        (
            format!("http://feed.test:{}/a.ics", site.port),
            FeedProblem::NotHttps,
        ),
        (
            "https://feed.test:8443/a.ics".to_owned(),
            FeedProblem::NotAllowed,
        ),
        (
            format!("https://user:pw@feed.test:{}/a.ics", site.port),
            FeedProblem::NotAllowed,
        ),
    ];
    for (address, problem) in cases {
        let url = url::Url::parse(&address).unwrap();
        assert_eq!(
            f.fetch(&url, &Validators::default()).await,
            Err(problem),
            "{address}"
        );
    }
    assert_eq!(site.heads(), Vec::<String>::new());
}

#[tokio::test]
async fn every_redirect_is_checked_again() {
    let site = Site::start(vec![
        ("/to-port", moved("https://feed.test:8443/a.ics")),
        ("/to-good", moved("/good.ics")),
        ("/good.ics", ok(CAL)),
        ("/r1", moved("/r2")),
        ("/r2", moved("/r3")),
        ("/r3", moved("/r4")),
        ("/r4", moved("/good.ics")),
    ])
    .await;
    // Redirects to the listener's own (test) port, so only the scheme or the
    // address refuses them.
    let port = site.port;
    site.set("/to-http", moved(&format!("http://feed.test:{port}/a.ics")));
    site.set(
        "/to-private",
        moved(&format!("https://private.test:{port}/a.ics")),
    );
    site.set(
        "/to-metadata",
        moved(&format!("https://meta.test:{port}/latest/meta-data")),
    );
    site.set(
        "/to-literal",
        moved(&format!("https://10.0.0.1:{port}/a.ics")),
    );
    let dns = dns();
    dns.set("meta.test", &[ip("169.254.169.254")]);
    let f = fetcher(&dns, &site);
    let none = Validators::default();
    let at = |path: &str| site.url("feed.test", path);
    assert_eq!(
        f.fetch(&at("/to-http"), &none).await,
        Err(FeedProblem::NotHttps)
    );
    assert_eq!(
        f.fetch(&at("/to-private"), &none).await,
        Err(FeedProblem::Unreachable)
    );
    assert_eq!(
        f.fetch(&at("/to-metadata"), &none).await,
        Err(FeedProblem::Unreachable)
    );
    assert_eq!(
        f.fetch(&at("/to-literal"), &none).await,
        Err(FeedProblem::Unreachable)
    );
    assert_eq!(
        f.fetch(&at("/to-port"), &none).await,
        Err(FeedProblem::NotAllowed)
    );
    let got = f.fetch(&at("/to-good"), &none).await.unwrap();
    assert!(matches!(got, Fetched::Body(b, _) if b == CAL));
    // Three redirects are followed, a fourth is not.
    assert_eq!(
        f.fetch(&at("/r1"), &none).await,
        Err(FeedProblem::TooManyRedirects)
    );
    let asked = site.heads().iter().filter(|h| h.contains("GET /r")).count();
    assert_eq!(asked, 4, "r1 to r4 asked, the fourth redirect not followed");
    assert!(
        !site.heads().iter().any(|h| h.contains("GET /a.ics")),
        "no refused target was asked"
    );
}

#[tokio::test]
async fn answers_over_five_megabytes_are_refused_while_they_stream() {
    let site = Site::start(vec![
        (
            "/declared",
            Reply::Raw(
                "200 OK",
                vec![("Content-Length", (MAX_BYTES + 1).to_string())],
                Vec::new(),
            ),
        ),
        ("/streamed", Reply::Stream(64 * 1024)),
        ("/fits", Reply::Stream(8 * 1024)),
    ])
    .await;
    let f = fetcher(&dns(), &site).with_limits(Rules::default(), TIME_LIMIT, 32 * 1024);
    let none = Validators::default();
    assert_eq!(
        f.fetch(&site.url("feed.test", "/declared"), &none).await,
        Err(FeedProblem::TooLarge)
    );
    assert_eq!(
        f.fetch(&site.url("feed.test", "/streamed"), &none).await,
        Err(FeedProblem::TooLarge)
    );
    let got = f
        .fetch(&site.url("feed.test", "/fits"), &none)
        .await
        .unwrap();
    assert!(matches!(got, Fetched::Body(b, _) if b.len() == 8 * 1024));
}

#[tokio::test]
async fn a_site_that_does_not_answer_is_given_up_in_time() {
    let site = Site::start(vec![("/silent", Reply::Silent)]).await;
    let rules = Rules {
        head: Duration::from_secs(30),
        ..Rules::default()
    };
    let f = fetcher(&dns(), &site).with_limits(rules, Duration::from_millis(500), MAX_BYTES);
    let started = std::time::Instant::now();
    assert_eq!(
        f.fetch(&site.url("feed.test", "/silent"), &Validators::default())
            .await,
        Err(FeedProblem::TimedOut)
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn refusals_by_the_site_are_told_apart() {
    let site = Site::start(vec![
        (
            "/secret",
            Reply::Raw(
                "401 Unauthorized",
                vec![("Content-Length", "0".into())],
                Vec::new(),
            ),
        ),
        (
            "/gone",
            Reply::Raw("410 Gone", vec![("Content-Length", "0".into())], Vec::new()),
        ),
    ])
    .await;
    let f = fetcher(&dns(), &site);
    let none = Validators::default();
    assert_eq!(
        f.fetch(&site.url("feed.test", "/secret"), &none).await,
        Err(FeedProblem::Refused)
    );
    assert_eq!(
        f.fetch(&site.url("feed.test", "/gone"), &none).await,
        Err(FeedProblem::NotFound)
    );
    assert_eq!(
        f.fetch(&site.url("feed.test", "/missing"), &none).await,
        Err(FeedProblem::NotFound)
    );
    // A name nobody knows.
    assert_eq!(
        f.fetch(&site.url("nowhere.test", "/a.ics"), &none).await,
        Err(FeedProblem::Unreachable)
    );
}

/// Limits far above anything a test reaches, but those given.
fn roomy() -> SiteLimits {
    SiteLimits {
        host_at_once: 100,
        host_per_window: 100,
        address_at_once: 100,
        address_per_window: 100,
        person_share: 100,
        person_new: 100,
        ..SiteLimits::default()
    }
}

#[tokio::test]
async fn a_host_over_its_budget_is_not_asked() {
    let site = Site::start(vec![("/a.ics", plain(CAL))]).await;
    let f = fetcher(&dns(), &site).with_site_limits(SiteLimits {
        host_per_window: 2,
        ..roomy()
    });
    let at = site.url("feed.test", "/a.ics");
    let none = Validators::default();
    for who in ["ada", "ben"] {
        assert!(f.fetch_as(who, &at, &none).await.is_ok());
    }
    // A third, by anyone: the site is not asked (nor its name looked up).
    assert_eq!(
        f.fetch_as("cy", &at, &none).await,
        Err(FetchError::SiteBusy)
    );
    assert_eq!(FetchError::SiteBusy.problem(), FeedProblem::Busy);
    assert_eq!(site.heads().len(), 2);
    // Another host has its own budget.
    assert!(f
        .fetch_as("cy", &site.url("other.test", "/a.ics"), &none)
        .await
        .is_ok());
}

#[tokio::test]
async fn an_address_is_counted_across_the_names_that_lead_to_it() {
    let site = Site::start(vec![("/a.ics", plain(CAL))]).await;
    let f = fetcher(&dns(), &site).with_site_limits(SiteLimits {
        address_per_window: 2,
        ..roomy()
    });
    let none = Validators::default();
    assert!(f
        .fetch_as("ada", &site.url("feed.test", "/a.ics"), &none)
        .await
        .is_ok());
    assert!(f
        .fetch_as("ben", &site.url("other.test", "/a.ics"), &none)
        .await
        .is_ok());
    // feed.test and other.test are both 127.0.0.1.
    assert_eq!(
        f.fetch_as("cy", &site.url("other.test", "/a.ics"), &none)
            .await,
        Err(FetchError::SiteBusy)
    );
    assert_eq!(site.heads().len(), 2);
}

#[tokio::test]
async fn one_person_takes_only_their_share_of_a_site() {
    let site = Site::start(vec![("/a.ics", plain(CAL))]).await;
    let f = fetcher(&dns(), &site).with_site_limits(SiteLimits {
        person_share: 2,
        ..roomy()
    });
    let at = site.url("feed.test", "/a.ics");
    let none = Validators::default();
    assert!(f.fetch_as("ada", &at, &none).await.is_ok());
    assert!(f.fetch_as("ada", &at, &none).await.is_ok());
    assert_eq!(
        f.fetch_as("ada", &at, &none).await,
        Err(FetchError::SiteBusy)
    );
    // Others still have room.
    assert!(f.fetch_as("ben", &at, &none).await.is_ok());
    assert_eq!(site.heads().len(), 3);
}

#[test]
fn a_site_runs_at_most_its_requests_at_once_and_frees_them_when_done() {
    let budget = SiteBudget::with_limits(SiteLimits {
        host_at_once: 2,
        ..roomy()
    });
    let host = || vec![SiteKey::host("feed.test")];
    let first = budget.take(host(), "ada").unwrap();
    let second = budget.take(host(), "ben").unwrap();
    assert!(budget.take(host(), "cy").is_none());
    // A trailing dot is the same host (code review F8).
    assert!(budget
        .take(vec![SiteKey::host("feed.test.")], "cy")
        .is_none());
    drop(first);
    let third = budget.take(host(), "cy").unwrap();
    drop((second, third));
    // All or nothing: a refused address takes nothing of the others.
    let budget = SiteBudget::with_limits(SiteLimits {
        address_at_once: 1,
        ..roomy()
    });
    let a = SiteKey::address(ip("93.184.216.34"));
    let b = SiteKey::address(ip("93.184.216.35"));
    let held = budget.take(vec![b.clone()], "ada").unwrap();
    assert!(budget.take(vec![a.clone(), b.clone()], "ben").is_none());
    // The IPv4-mapped form of an address is that address (security
    // review F5).
    assert!(budget
        .take(vec![SiteKey::address(ip("::ffff:93.184.216.35"))], "ben")
        .is_none());
    assert!(budget.take(vec![a.clone()], "ben").is_some());
    drop(held);
}

#[test]
fn a_full_table_forgets_its_oldest_idle_site_and_locks_nobody_out() {
    // Security review F1.
    let budget = SiteBudget::with_limits(SiteLimits {
        tracked: 3,
        ..roomy()
    });
    let site = |n: u8| SiteKey::address(IpAddr::from([93, 184, 216, n]));
    // A running site is never forgotten: with all three running, a new
    // one is busy.
    let passes: Vec<_> = (1..=3)
        .map(|n| budget.take(vec![site(n)], "ada").unwrap())
        .collect();
    assert!(budget.take(vec![site(4)], "ben").is_none());
    drop(passes);
    // Once idle, the one used least recently makes room for someone else.
    let _again = budget.take(vec![site(2)], "ada").unwrap();
    let _third = budget.take(vec![site(3)], "ada").unwrap();
    assert!(budget.take(vec![site(4)], "ben").is_some());
    // site 1 was forgotten (its count started over); 2 and 3 are kept.
    let table = budget.lock();
    assert!(!table.sites.contains_key(&site(1)));
    assert!(table.sites.contains_key(&site(2)) && table.sites.contains_key(&site(3)));
    drop(table);

    // One person adds at most their share of new sites in a window.
    let budget = SiteBudget::with_limits(SiteLimits {
        person_new: 2,
        ..roomy()
    });
    assert!(budget.take(vec![site(1)], "ada").is_some());
    assert!(budget.take(vec![site(2)], "ada").is_some());
    assert!(budget.take(vec![site(3)], "ada").is_none());
    // Sites already known are not new.
    assert!(budget.take(vec![site(1)], "ada").is_some());
    assert!(budget.take(vec![site(3)], "ben").is_some());
}

#[tokio::test]
async fn a_site_that_asks_to_wait_is_left_alone_by_that_person_then_by_everyone() {
    let site = Site::start(vec![
        (
            "/busy.ics",
            Reply::Raw(
                "429 Too Many Requests",
                vec![
                    ("Retry-After", "120".into()),
                    ("Content-Length", "0".into()),
                ],
                Vec::new(),
            ),
        ),
        (
            "/down.ics",
            Reply::Raw(
                "503 Service Unavailable",
                vec![("Content-Length", "0".into())],
                Vec::new(),
            ),
        ),
        ("/a.ics", plain(CAL)),
    ])
    .await;
    let f = fetcher(&dns(), &site);
    let none = Validators::default();
    let got = f
        .fetch_as("ada", &site.url("feed.test", "/busy.ics"), &none)
        .await;
    assert_eq!(
        got,
        Err(FetchError::Throttled(Some(Duration::from_mins(2))))
    );
    assert_eq!(
        FetchError::Throttled(None).problem(),
        FeedProblem::Refused,
        "the person is told the site refused"
    );
    // Security review F3: that person leaves the host alone for a while,
    // others still reach it.
    assert_eq!(
        f.fetch_as("ada", &site.url("feed.test", "/a.ics"), &none)
            .await,
        Err(FetchError::SiteBusy)
    );
    assert!(f
        .fetch_as("ben", &site.url("feed.test", "/a.ics"), &none)
        .await
        .is_ok());
    assert_eq!(site.heads().len(), 2);
    // Once it asked a second person to wait, nobody asks it for a while.
    assert!(matches!(
        f.fetch_as("ben", &site.url("feed.test", "/busy.ics"), &none)
            .await,
        Err(FetchError::Throttled(_))
    ));
    assert_eq!(
        f.fetch_as("cy", &site.url("feed.test", "/a.ics"), &none)
            .await,
        Err(FetchError::SiteBusy)
    );
    assert_eq!(site.heads().len(), 3);
    // A 503 without Retry-After holds its host too, for that person.
    assert_eq!(
        f.fetch_as("ada", &site.url("other.test", "/down.ics"), &none)
            .await,
        Err(FetchError::Throttled(None))
    );
    assert_eq!(
        f.fetch_as("ada", &site.url("other.test", "/a.ics"), &none)
            .await,
        Err(FetchError::SiteBusy)
    );
    assert!(f
        .fetch_as("ben", &site.url("other.test", "/a.ics"), &none)
        .await
        .is_ok());
    assert_eq!(site.heads().len(), 5);
}

#[test]
fn one_persons_throttled_answers_never_hold_the_site_for_others() {
    // Security recheck N1: however many answers to one person.
    let budget = SiteBudget::with_limits(roomy());
    let host = SiteKey::host("feed.test");
    drop(budget.take(vec![host.clone()], "ada").unwrap());
    for _ in 0..10 {
        budget.hold(&host, "ada", Duration::from_mins(15));
    }
    // Held in full for that person.
    assert!(budget.take(vec![host.clone()], "ada").is_none());
    // Not for anyone else.
    drop(budget.take(vec![host.clone()], "ben").unwrap());
    // A second person answered so: held for everyone.
    budget.hold(&host, "ben", Duration::from_mins(1));
    assert!(budget.take(vec![host], "cy").is_none());
}

#[test]
fn stale_queue_entries_never_make_a_full_table_refuse_a_new_site() {
    // Security recheck N2: a full table whose queue starts with many stale
    // entries (sites used again since) still makes room.
    let budget = SiteBudget::with_limits(SiteLimits {
        tracked: 3,
        ..roomy()
    });
    let site = |n: u8| SiteKey::address(IpAddr::from([93, 184, 216, n]));
    // Each use of a known site leaves a stale entry behind: 89 at the front
    // of the queue, more than the 64 live sites eviction looks at.
    for _ in 0..90 {
        drop(budget.take(vec![site(1)], "ada").unwrap());
    }
    for n in 2..=3 {
        drop(budget.take(vec![site(n)], "ada").unwrap());
    }
    // site 1, the least recently used, goes; the newcomer gets in.
    drop(budget.take(vec![site(4)], "ben").unwrap());
    let table = budget.lock();
    assert!(!table.sites.contains_key(&site(1)));
    assert!(table.sites.contains_key(&site(4)));
}

#[test]
fn retry_after_is_read_as_seconds_or_a_date_within_bounds() {
    assert_eq!(retry_after("120"), Some(Duration::from_mins(2)));
    assert_eq!(retry_after(" 0 "), Some(Duration::ZERO));
    assert_eq!(
        retry_after("99999999999999999999999"),
        Some(RETRY_AFTER_MAX)
    );
    assert_eq!(retry_after("31536000"), Some(RETRY_AFTER_MAX));
    // A date in the past: now.
    assert_eq!(
        retry_after("Wed, 21 Oct 2015 07:28:00 GMT"),
        Some(Duration::ZERO)
    );
    // The two older forms of an HTTP date (code review F5).
    assert_eq!(
        http_date("Sunday, 06-Nov-94 08:49:37 GMT").map(jiff::Timestamp::as_second),
        Some(784_111_777)
    );
    assert_eq!(
        http_date("Sun Nov  6 08:49:37 1994").map(jiff::Timestamp::as_second),
        Some(784_111_777)
    );
    assert_eq!(
        retry_after("Sun Nov  6 08:49:37 1994"),
        Some(Duration::ZERO)
    );
    let soon = jiff::Timestamp::now()
        .checked_add(jiff::SignedDuration::from_hours(1))
        .unwrap();
    let text = jiff::fmt::rfc2822::DateTimePrinter::new()
        .timestamp_to_rfc9110_string(&soon)
        .unwrap();
    let wait = retry_after(&text).unwrap();
    assert!(
        wait > Duration::from_secs(3_500) && wait <= Duration::from_hours(1),
        "{text}: {wait:?}"
    );
    for bad in ["", "soon", "-5", "1.5", "12 minutes"] {
        assert_eq!(retry_after(bad), None, "{bad:?}");
    }
}

#[tokio::test]
async fn the_last_version_is_sent_to_its_own_site_only() {
    let site = Site::start(vec![("/b.ics", plain(CAL))]).await;
    let port = site.port;
    site.set(
        "/moved.ics",
        moved(&format!("https://other.test:{port}/b.ics")),
    );
    let f = fetcher(&dns(), &site);
    let mine = Validators {
        etag: Some("\"v7\"".into()),
        last_modified: Some("Mon, 29 Nov 2027 10:00:00 GMT".into()),
    };
    let got = f
        .fetch(&site.url("feed.test", "/moved.ics"), &mine)
        .await
        .unwrap();
    assert!(matches!(got, Fetched::Body(b, _) if b == CAL));
    let heads: Vec<String> = site
        .heads()
        .iter()
        .map(|h| h.to_ascii_lowercase())
        .collect();
    assert_eq!(heads.len(), 2);
    assert!(heads[0].contains("if-none-match: \"v7\""), "{}", heads[0]);
    assert!(heads[0].contains("if-modified-since:"), "{}", heads[0]);
    assert!(!heads[1].contains("if-none-match"), "{}", heads[1]);
    assert!(!heads[1].contains("if-modified-since"), "{}", heads[1]);
}

#[tokio::test]
async fn a_certificate_for_another_name_is_refused() {
    let site = Site::start(vec![("/a.ics", ok(CAL))]).await;
    let dns = dns();
    dns.set("wrong.test", &[ip("127.0.0.1")]);
    let f = fetcher(&dns, &site);
    assert_eq!(
        f.fetch(&site.url("wrong.test", "/a.ics"), &Validators::default())
            .await,
        Err(FeedProblem::Unreachable)
    );
}
