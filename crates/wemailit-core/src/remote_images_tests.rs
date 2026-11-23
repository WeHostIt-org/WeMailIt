//! Load Images: the address checks, the fetcher against a local listener (no
//! test reaches the internet), the limits, the sniffing, the sanitiser's list
//! and embedding, the report and the kept loads.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;
use crate::html::{sanitize_with, RemoteSource};
use crate::net::FixedDns;

/// A 1×1 PNG.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89\0\0\0\rIDATx\xdac\xf8\x0f\x00\x00\x01\x01\x00\x05\x18\xd8N\0\0\0\0IEND\xaeB`\x82";
/// A 1×1 GIF.
const GIF: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
const SVG: &[u8] = b"<svg xmlns=\"http://www.w3.org/2000/svg\" onload=\"alert(1)\"/>";

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

#[test]
fn only_public_addresses_on_ports_80_and_443_are_fetched_from() {
    let refused = [
        "127.0.0.1",
        "127.8.9.10",
        "0.0.0.0",
        "10.0.0.1",
        "172.16.5.4",
        "172.31.255.255",
        "192.168.1.1",
        "169.254.1.1",
        "169.254.169.254", // cloud metadata
        "169.254.170.2",
        "100.100.100.200",
        "192.0.0.192",
        "100.64.0.1", // shared (CGNAT)
        "100.127.255.254",
        "224.0.0.1",
        "239.255.255.250",
        "255.255.255.255",
        "192.0.2.1",
        "198.51.100.7",
        "203.0.113.9",
        "198.18.0.1",
        "240.0.0.1",
        "::",
        "::1",
        "fe80::1",
        "fc00::1",
        "fd12:3456::1",
        "fd00:ec2::254", // AWS metadata over IPv6
        "fec0::1",
        "ff02::1",
        "::ffff:127.0.0.1", // IPv4-mapped
        "::ffff:10.0.0.1",
        "::ffff:169.254.169.254",
        "::127.0.0.1",        // IPv4-compatible
        "64:ff9b::a00:1",     // NAT64 of 10.0.0.1
        "64:ff9b::7f00:1",    // NAT64 of 127.0.0.1
        "64:ff9b::a9fe:a9fe", // NAT64 of the metadata address
        "64:ff9b:1::a9fe:a9fe",
        "64:ff9b:1::1",   // local-use NAT64
        "2002:7f00:1::1", // 6to4 of 127.0.0.1
        "2002:a00:1::1",  // 6to4 of 10.0.0.1
        "2001:db8::1",    // documentation
        "100::1",
        "168.63.129.16", // Azure WireServer
        "161.26.0.1",    // IBM Cloud service network
        "161.26.255.254",
        "166.8.0.1", // IBM Cloud private service endpoints (166.8.0.0/14)
        "166.11.255.254",
        "::ffff:168.63.129.16",
        "64:ff9b::a83f:8110", // NAT64 of 168.63.129.16
        "64:ff9b:1::a11a:1",  // local-use NAT64 of 161.26.0.1
    ];
    for addr in refused {
        for port in [80, 443] {
            assert!(
                !picture_address_allowed(ip(addr), port),
                "{addr}:{port} must be refused"
            );
        }
    }
    for addr in [
        "93.184.216.34",
        "8.8.8.8",
        "166.12.0.1", // just past 166.8.0.0/14
        "161.27.0.1",
        "168.63.129.17",
        "2606:4700:4700::1111",
        "::ffff:93.184.216.34",
    ] {
        assert!(picture_address_allowed(ip(addr), 80), "{addr}");
        assert!(picture_address_allowed(ip(addr), 443), "{addr}");
        for port in [0, 21, 22, 25, 143, 993, 8080, 8443, 6379] {
            assert!(!picture_address_allowed(ip(addr), port), "{addr}:{port}");
        }
    }
    // A fetcher without the test hook allows no loopback port at all.
    let production = Fetcher::default();
    assert!(!production.address_allowed(ip("127.0.0.1"), 80));
    assert!(!production.port_allowed(8080));
}

/// What the local listener answers, by request path.
#[derive(Clone)]
enum Reply {
    /// Status line, extra headers, body; the connection then closes.
    Raw(&'static str, Vec<(&'static str, String)>, Vec<u8>),
    /// Accepts and never answers.
    Silent,
    /// Sends a `200` head (declaring `.0` bytes) and the first `.1` bytes of
    /// a PNG, then stalls.
    Stall(usize, usize),
    /// Sends a `200` head and then one byte every `.0` milliseconds.
    Drip(u64),
}

fn ok(body: &[u8]) -> Reply {
    Reply::Raw(
        "200 OK",
        vec![("Content-Length", body.len().to_string())],
        body.to_vec(),
    )
}

/// A local HTTP listener on 127.0.0.1 that answers by path and records every
/// request head it gets.
struct Site {
    port: u16,
    heads: Arc<Mutex<Vec<String>>>,
}

impl Site {
    async fn start(replies: Vec<(&'static str, Reply)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let heads = Arc::new(Mutex::new(Vec::new()));
        let replies: Arc<HashMap<&'static str, Reply>> = Arc::new(replies.into_iter().collect());
        let seen = Arc::clone(&heads);
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let replies = Arc::clone(&replies);
                let seen = Arc::clone(&seen);
                tokio::spawn(async move {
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
                    seen.lock().unwrap().push(head);
                    match replies.get(path.as_str()).cloned() {
                        Some(Reply::Silent) => {
                            tokio::time::sleep(Duration::from_secs(60)).await;
                        }
                        Some(Reply::Stall(declared, sent)) => {
                            let head =
                                format!("HTTP/1.1 200 OK\r\nContent-Length: {declared}\r\n\r\n");
                            let _ = socket.write_all(head.as_bytes()).await;
                            let _ = socket.write_all(&PNG[..sent.min(PNG.len())]).await;
                            tokio::time::sleep(Duration::from_secs(60)).await;
                        }
                        Some(Reply::Drip(every)) => {
                            let _ = socket
                                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100000\r\n\r\n")
                                .await;
                            for byte in PNG.iter().cycle().take(100_000) {
                                if socket.write_all(&[*byte]).await.is_err() {
                                    return;
                                }
                                tokio::time::sleep(Duration::from_millis(every)).await;
                            }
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
                        }
                    }
                });
            }
        });
        Self { port, heads }
    }

    fn url(&self, host: &str, path: &str) -> String {
        format!("http://{host}:{}{path}", self.port)
    }

    fn heads(&self) -> Vec<String> {
        self.heads.lock().unwrap().clone()
    }
}

/// A fetcher whose names resolve through `dns`, allowed to reach the
/// listener's loopback port only.
fn fetcher(dns: &Arc<FixedDns>, site: &Site) -> Arc<Fetcher> {
    Arc::new(Fetcher::for_tests(
        None,
        Resolver::Fixed(Arc::clone(dns)),
        Some(site.port),
    ))
}

fn requests() -> RequestBudget {
    RequestBudget::new(MESSAGE_REQUESTS, MESSAGE_REDIRECTS)
}

async fn one(fetcher: &Fetcher, url: &str, cap: usize) -> Result<Vec<u8>, PictureFailure> {
    fetcher
        .fetch(
            url,
            cap,
            &ByteBudget::new(1 << 20),
            &requests(),
            &AtomicBool::new(false),
        )
        .await
}

#[tokio::test]
async fn a_picture_is_fetched_with_nothing_that_identifies_anyone() {
    let site = Site::start(vec![("/a.png?x=1", ok(PNG))]).await;
    let dns = FixedDns::new();
    dns.set("pics.test", &[ip("127.0.0.1")]);
    let f = fetcher(&dns, &site);
    let asked = AtomicBool::new(false);
    let got = f
        .fetch(
            &site.url("pics.test", "/a.png?x=1#frag"),
            1 << 20,
            &ByteBudget::new(1 << 20),
            &requests(),
            &asked,
        )
        .await;
    assert_eq!(got.unwrap(), PNG);
    assert!(asked.load(Ordering::SeqCst));
    let heads = site.heads();
    assert_eq!(heads.len(), 1);
    let head = heads[0].to_ascii_lowercase();
    assert!(head.starts_with("get /a.png?x=1 http/1.1\r\n"), "{head}");
    assert!(
        head.contains(&format!("\r\nhost: pics.test:{}\r\n", site.port)),
        "{head}"
    );
    assert!(head.contains("\r\nuser-agent: wemailit\r\n"), "{head}");
    assert!(head.contains("\r\naccept-encoding: identity\r\n"), "{head}");
    for never in [
        "cookie",
        "referer",
        "authorization",
        "x-forwarded",
        "forwarded",
        "origin",
        "#frag",
    ] {
        assert!(!head.contains(never), "{never} in {head}");
    }
    // The name was looked up once, and the checked address was connected to.
    assert_eq!(dns.lookups(), 1);
}

#[tokio::test]
async fn the_dns_answer_is_checked_whole_and_used_once() {
    let site = Site::start(vec![("/a.png", ok(PNG))]).await;
    let dns = FixedDns::new();
    // One private address among the answers refuses the host, before any
    // connection.
    dns.set("mixed.test", &[ip("127.0.0.1"), ip("10.0.0.1")]);
    dns.set("private.test", &[ip("192.168.1.10")]);
    dns.set("metadata.test", &[ip("169.254.169.254")]);
    dns.set("mapped.test", &[ip("::ffff:10.1.2.3")]);
    let f = fetcher(&dns, &site);
    for host in [
        "mixed.test",
        "private.test",
        "metadata.test",
        "mapped.test",
        "unknown.test",
    ] {
        assert_eq!(
            one(&f, &site.url(host, "/a.png"), 1 << 20).await,
            Err(PictureFailure::Unreachable),
            "{host}"
        );
    }
    assert!(site.heads().is_empty(), "nothing was connected to");
    // A second lookup would give a private address: there is none, the
    // first (checked) answer is connected to.
    dns.set("rebind.test", &[ip("127.0.0.1")]);
    let before = dns.lookups();
    assert_eq!(
        one(&f, &site.url("rebind.test", "/a.png"), 1 << 20)
            .await
            .unwrap(),
        PNG
    );
    assert_eq!(dns.lookups() - before, 1);
}

#[tokio::test]
async fn ports_schemes_and_credentials_are_refused_without_a_request() {
    let site = Site::start(vec![("/a.png", ok(PNG))]).await;
    let dns = FixedDns::new();
    dns.set("pics.test", &[ip("127.0.0.1")]);
    let f = fetcher(&dns, &site);
    let other_port = if site.port == 65535 {
        65534
    } else {
        site.port + 1
    };
    for url in [
        format!("http://pics.test:{other_port}/a.png"),
        format!("http://user:pw@pics.test:{}/a.png", site.port),
        format!("http://user@pics.test:{}/a.png", site.port),
        format!("ftp://pics.test:{}/a.png", site.port),
        "file:///etc/passwd".to_owned(),
        "data:image/png;base64,AAAA".to_owned(),
        "not a url".to_owned(),
    ] {
        assert_eq!(
            one(&f, &url, 1 << 20).await,
            Err(PictureFailure::Unreachable),
            "{url}"
        );
    }
    assert!(site.heads().is_empty(), "nothing was requested");
    assert_eq!(dns.lookups(), 0, "refused before any lookup");
}

#[tokio::test]
async fn redirects_are_checked_again_and_limited() {
    let port_holder = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let free_port = port_holder.local_addr().unwrap().port();
    let site = Site::start(vec![
        (
            "/to-private",
            Reply::Raw(
                "302 Found",
                vec![("Location", "http://10.0.0.1/x.png".into())],
                Vec::new(),
            ),
        ),
        (
            "/to-metadata",
            Reply::Raw(
                "301 Moved",
                vec![("Location", "http://169.254.169.254/latest/meta-data".into())],
                Vec::new(),
            ),
        ),
        (
            "/to-other-port",
            Reply::Raw(
                "307 Temporary",
                vec![("Location", format!("http://127.0.0.1:{free_port}/a.png"))],
                Vec::new(),
            ),
        ),
        (
            "/to-ftp",
            Reply::Raw(
                "302 Found",
                vec![("Location", "ftp://pics.test/a.png".into())],
                Vec::new(),
            ),
        ),
        (
            "/to-file",
            Reply::Raw(
                "302 Found",
                vec![("Location", "file:///etc/passwd".into())],
                Vec::new(),
            ),
        ),
        (
            "/hop1",
            Reply::Raw("302 Found", vec![("Location", "/hop2".into())], Vec::new()),
        ),
        (
            "/hop2",
            Reply::Raw(
                "303 See Other",
                vec![("Location", "/hop3".into())],
                Vec::new(),
            ),
        ),
        (
            "/hop3",
            Reply::Raw(
                "308 Permanent",
                vec![("Location", "/a.png".into())],
                Vec::new(),
            ),
        ),
        ("/a.png", ok(GIF)),
        (
            "/loop",
            Reply::Raw("302 Found", vec![("Location", "/loop".into())], Vec::new()),
        ),
    ])
    .await;
    let dns = FixedDns::new();
    dns.set("pics.test", &[ip("127.0.0.1")]);
    let f = fetcher(&dns, &site);
    for path in [
        "/to-private",
        "/to-metadata",
        "/to-other-port",
        "/to-ftp",
        "/to-file",
    ] {
        assert_eq!(
            one(&f, &site.url("pics.test", path), 1 << 20).await,
            Err(PictureFailure::Unreachable),
            "{path}"
        );
    }
    // Only the first request of each reached anything.
    assert_eq!(site.heads().len(), 5);
    drop(port_holder);
    // Three redirects are followed, a fourth is not.
    assert_eq!(
        one(&f, &site.url("pics.test", "/hop1"), 1 << 20)
            .await
            .unwrap(),
        GIF
    );
    let before = site.heads().len();
    assert_eq!(
        one(&f, &site.url("pics.test", "/loop"), 1 << 20).await,
        Err(PictureFailure::Unreachable)
    );
    assert_eq!(site.heads().len() - before, MAX_REDIRECTS + 1);
}

#[tokio::test]
async fn the_byte_limits_apply_while_the_body_streams_in() {
    let big = {
        let mut b = PNG.to_vec();
        b.resize(5000, 0);
        b
    };
    let site = Site::start(vec![
        // No length: read until the connection closes.
        ("/unlabelled", Reply::Raw("200 OK", Vec::new(), big.clone())),
        // Declared too large: refused from the header already.
        (
            "/declared",
            Reply::Raw(
                "200 OK",
                vec![("Content-Length", "999999999".into())],
                Vec::new(),
            ),
        ),
        ("/small", ok(PNG)),
        ("/fits", ok(&big)),
    ])
    .await;
    let dns = FixedDns::new();
    dns.set("pics.test", &[ip("127.0.0.1")]);
    let f = fetcher(&dns, &site);
    assert_eq!(
        one(&f, &site.url("pics.test", "/unlabelled"), 4096).await,
        Err(PictureFailure::TooLarge)
    );
    assert_eq!(
        one(&f, &site.url("pics.test", "/declared"), 4096).await,
        Err(PictureFailure::TooLarge)
    );
    assert_eq!(
        one(&f, &site.url("pics.test", "/small"), 4096)
            .await
            .unwrap(),
        PNG
    );
    // The message's total: what fails is given back, what is kept is not.
    let budget = ByteBudget::new(6000);
    let asked = AtomicBool::new(false);
    assert!(f
        .fetch(
            &site.url("pics.test", "/fits"),
            8000,
            &budget,
            &requests(),
            &asked
        )
        .await
        .is_ok());
    assert_eq!(budget.left(), 1000);
    assert_eq!(
        f.fetch(
            &site.url("pics.test", "/fits"),
            8000,
            &budget,
            &requests(),
            &asked
        )
        .await,
        Err(PictureFailure::TooLarge)
    );
    assert_eq!(budget.left(), 1000);
    assert!(f
        .fetch(
            &site.url("pics.test", "/small"),
            8000,
            &budget,
            &requests(),
            &asked
        )
        .await
        .is_ok());
}

#[tokio::test]
async fn pictures_are_sniffed_from_their_bytes() {
    let site = Site::start(vec![
        (
            "/svg-as-png",
            Reply::Raw(
                "200 OK",
                vec![
                    ("Content-Type", "image/png".into()),
                    ("Content-Length", SVG.len().to_string()),
                ],
                SVG.to_vec(),
            ),
        ),
        (
            "/html",
            Reply::Raw(
                "200 OK",
                vec![("Content-Type", "image/gif".into())],
                b"<html><script>alert(1)</script>".to_vec(),
            ),
        ),
        (
            "/png-as-text",
            Reply::Raw(
                "200 OK",
                vec![("Content-Type", "text/html".into())],
                PNG.to_vec(),
            ),
        ),
        (
            "/gone",
            Reply::Raw("410 Gone", vec![("Content-Length", "0".into())], Vec::new()),
        ),
        (
            "/error",
            Reply::Raw(
                "500 Internal Server Error",
                vec![("Content-Length", "3".into())],
                b"bad".to_vec(),
            ),
        ),
    ])
    .await;
    let dns = FixedDns::new();
    dns.set("pics.test", &[ip("127.0.0.1")]);
    let f = fetcher(&dns, &site);
    let get = |path: &'static str| {
        let f = Arc::clone(&f);
        let url = site.url("pics.test", path);
        async move { one(&f, &url, 1 << 20).await }
    };
    assert_eq!(get("/svg-as-png").await, Err(PictureFailure::NotPicture));
    assert_eq!(get("/html").await, Err(PictureFailure::NotPicture));
    assert_eq!(get("/png-as-text").await.unwrap(), PNG);
    assert_eq!(get("/missing").await, Err(PictureFailure::NotFound));
    assert_eq!(get("/gone").await, Err(PictureFailure::NotFound));
    assert_eq!(get("/error").await, Err(PictureFailure::Unreachable));
}

#[tokio::test]
async fn a_message_fetches_at_most_fifty_pictures_within_its_time_limit() {
    let site = Site::start(vec![("/a.png", ok(PNG)), ("/silent.png", Reply::Silent)]).await;
    let dns = FixedDns::new();
    dns.set("pics.test", &[ip("127.0.0.1")]);
    let f = fetcher(&dns, &site);
    let addresses: Vec<String> = (0..60)
        .map(|i| site.url("pics.test", &format!("/a.png?{i}")))
        .collect();
    // The listener answers "/a.png?N" with 404 (exact paths only): all 50
    // are asked for, none past them.
    let fetched = f
        .fetch_all(addresses, 1 << 20, 1 << 20, MESSAGE_REQUESTS)
        .await;
    assert_eq!(fetched.results.len(), MAX_PICTURES);
    assert!(fetched.asked);
    assert_eq!(site.heads().len(), MAX_PICTURES);
    assert!(fetched
        .results
        .iter()
        .all(|(_, r)| *r == Err(PictureFailure::NotFound)));
    // A site that never answers ends at the message's time limit.
    let started = std::time::Instant::now();
    let fetched = f
        .fetch_all_within(
            vec![
                site.url("pics.test", "/silent.png"),
                site.url("pics.test", "/a.png"),
            ],
            1 << 20,
            1 << 20,
            MESSAGE_REQUESTS,
            Duration::from_millis(400),
        )
        .await;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(fetched.results[0].1, Err(PictureFailure::TimedOut));
    assert_eq!(fetched.results[1].1.as_deref(), Ok(PNG));
    // Nothing to fetch: nothing asked.
    assert!(!f.fetch_all(Vec::new(), 1, 1, MESSAGE_REQUESTS).await.asked);
}

/// Short times for the stall tests; the other rules as in production.
fn quick() -> Rules {
    Rules {
        dns: Duration::from_millis(300),
        head: Duration::from_millis(300),
        idle: Duration::from_millis(300),
        rate_grace: Duration::from_millis(300),
        min_rate: 1000,
        slot_wait: Duration::from_millis(200),
        ..Rules::default()
    }
}

fn quick_fetcher(dns: &Arc<FixedDns>, site: &Site, rules: Rules) -> Arc<Fetcher> {
    Arc::new(
        Fetcher::for_tests(None, Resolver::Fixed(Arc::clone(dns)), Some(site.port))
            .with_rules(rules),
    )
}

#[tokio::test]
async fn a_site_that_accepts_and_says_nothing_frees_its_slot_early() {
    let site = Site::start(vec![("/silent.png", Reply::Silent)]).await;
    let dns = FixedDns::new();
    dns.set("pics.test", &[ip("127.0.0.1")]);
    let f = quick_fetcher(&dns, &site, quick());
    let started = std::time::Instant::now();
    assert_eq!(
        one(&f, &site.url("pics.test", "/silent.png"), 1 << 20).await,
        Err(PictureFailure::TimedOut)
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(site.heads().len(), 1, "the request was sent");
    // The production limits: an answer's head within 5 seconds.
    assert_eq!(Rules::default().head, HEAD_TIMEOUT);
    assert_eq!(HEAD_TIMEOUT, Duration::from_secs(5));
}

#[tokio::test]
async fn a_body_that_stalls_or_trickles_is_given_up() {
    let site = Site::start(vec![
        // A head and half a picture, then nothing.
        ("/stall.png", Reply::Stall(PNG.len(), PNG.len() / 2)),
        // One byte every 100 ms: about 10 bytes a second, under 1000.
        ("/drip.png", Reply::Drip(100)),
    ])
    .await;
    let dns = FixedDns::new();
    dns.set("pics.test", &[ip("127.0.0.1")]);
    let f = quick_fetcher(&dns, &site, quick());
    for path in ["/stall.png", "/drip.png"] {
        let started = std::time::Instant::now();
        let budget = ByteBudget::new(1 << 20);
        assert_eq!(
            f.fetch(
                &site.url("pics.test", path),
                1 << 20,
                &budget,
                &requests(),
                &AtomicBool::new(false)
            )
            .await,
            Err(PictureFailure::TimedOut),
            "{path}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{path}: {:?}",
            started.elapsed()
        );
        assert_eq!(budget.left(), 1 << 20, "{path}: the bytes are given back");
    }
    assert!(too_slow(100, Duration::from_secs(4), &Rules::default()));
    assert!(!too_slow(
        usize::try_from(MIN_BODY_RATE).unwrap(),
        BODY_RATE_GRACE + Duration::from_secs(1),
        &Rules::default()
    ));
    assert!(!too_slow(0, BODY_RATE_GRACE, &Rules::default()));
}

#[tokio::test]
async fn a_slow_lookup_times_out_without_a_connection() {
    let site = Site::start(vec![("/a.png", ok(PNG))]).await;
    let dns = FixedDns::new();
    dns.set("pics.test", &[ip("127.0.0.1")]);
    dns.set_delay(Duration::from_secs(5));
    let f = quick_fetcher(&dns, &site, quick());
    let started = std::time::Instant::now();
    assert_eq!(
        one(&f, &site.url("pics.test", "/a.png"), 1 << 20).await,
        Err(PictureFailure::TimedOut)
    );
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(site.heads().is_empty(), "nothing was connected to");
    assert_eq!(DNS_TIMEOUT, Duration::from_secs(5));
    assert!(DNS_TIMEOUT < MESSAGE_TIME_LIMIT);
}

#[tokio::test]
async fn one_owner_stalling_its_sites_does_not_starve_another() {
    let mut replies = vec![("/silent.png", Reply::Silent), ("/a.png", ok(PNG))];
    let paths: Vec<&'static str> = (0..MAX_PICTURES)
        .map(|i| leak(format!("/silent{i}.png")))
        .collect();
    replies.extend(paths.iter().map(|p| (*p, Reply::Silent)));
    let site = Site::start(replies).await;
    let dns = FixedDns::new();
    dns.set("stall.test", &[ip("127.0.0.1")]);
    dns.set("pics.test", &[ip("127.0.0.1")]);
    // Production rules: one load holds at most its own share of the engine.
    let f = fetcher(&dns, &site);
    let stalling: Vec<String> = paths.iter().map(|p| site.url("stall.test", p)).collect();
    let a = {
        let f = Arc::clone(&f);
        tokio::spawn(async move {
            f.fetch_all_within(
                stalling,
                1 << 20,
                1 << 20,
                MESSAGE_REQUESTS,
                Duration::from_secs(4),
            )
            .await
        })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    let started = std::time::Instant::now();
    let b = f
        .fetch_all(
            vec![site.url("pics.test", "/a.png")],
            1 << 20,
            1 << 20,
            MESSAGE_REQUESTS,
        )
        .await;
    assert_eq!(b.results[0].1.as_deref(), Ok(PNG));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    let a = a.await.unwrap();
    assert!(a.results.iter().all(|(_, r)| r.is_err()));
    assert!(
        a.results
            .iter()
            .any(|(_, r)| *r == Err(PictureFailure::TimedOut)),
        "the stalling site was really asked: {:?}",
        a.results
    );
    // At most its share at once, and at most the site's share.
    let stalled = site
        .heads()
        .iter()
        .filter(|h| h.starts_with("GET /silent"))
        .count();
    assert!(
        stalled <= PARALLEL_PER_MESSAGE.min(HOST_PARALLEL),
        "{stalled}"
    );

    // With every engine slot taken, a picture waits a short while, not the
    // message's whole time limit.
    let tight = quick_fetcher(
        &dns,
        &site,
        Rules {
            engine_parallel: 1,
            head: Duration::from_secs(10),
            ..quick()
        },
    );
    let hog = {
        let f = Arc::clone(&tight);
        let url = site.url("stall.test", "/silent.png");
        tokio::spawn(async move {
            f.fetch_all_within(vec![url], 1, 1, 1, Duration::from_secs(3))
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    let started = std::time::Instant::now();
    let waited = tight
        .fetch_all(
            vec![site.url("pics.test", "/a.png")],
            1 << 20,
            1 << 20,
            MESSAGE_REQUESTS,
        )
        .await;
    assert_eq!(waited.results[0].1, Err(PictureFailure::Limited));
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(!waited.asked, "nothing was asked of the site");
    drop(hog);
}

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

#[tokio::test]
async fn redirects_and_requests_come_from_a_budget_per_message() {
    let mut replies = vec![("/a.png", ok(PNG))];
    for i in 0..30 {
        replies.push((
            leak(format!("/r{i}")),
            Reply::Raw("302 Found", vec![("Location", "/a.png".into())], Vec::new()),
        ));
    }
    let site = Site::start(replies).await;
    let dns = FixedDns::new();
    dns.set("pics.test", &[ip("127.0.0.1")]);
    let f = fetcher(&dns, &site);
    let addresses: Vec<String> = (0..30)
        .map(|i| site.url("pics.test", &format!("/r{i}")))
        .collect();
    let fetched = f
        .fetch_all(addresses, 1 << 20, 1 << 20, MESSAGE_REQUESTS)
        .await;
    let loaded = fetched.results.iter().filter(|(_, r)| r.is_ok()).count();
    let limited = fetched
        .results
        .iter()
        .filter(|(_, r)| *r == Err(PictureFailure::Limited))
        .count();
    let redirects = usize::try_from(MESSAGE_REDIRECTS).unwrap();
    assert_eq!((loaded, limited), (redirects, 30 - redirects));
    assert_eq!(fetched.requests, 30 + MESSAGE_REDIRECTS);
    assert_eq!(site.heads().len(), 30 + redirects);

    // A smaller budget (the person's minute): only that many requests.
    let before = site.heads().len();
    let addresses: Vec<String> = (0..5)
        .map(|i| site.url("pics.test", &format!("/a.png?{i}")))
        .collect();
    let fetched = f.fetch_all(addresses, 1 << 20, 1 << 20, 3).await;
    assert_eq!(fetched.requests, 3);
    assert_eq!(site.heads().len() - before, 3);
    assert_eq!(
        fetched
            .results
            .iter()
            .filter(|(_, r)| *r == Err(PictureFailure::Limited))
            .count(),
        2
    );
    // Nothing left: nothing asked at all.
    let fetched = f
        .fetch_all(vec![site.url("pics.test", "/a.png")], 1 << 20, 1 << 20, 0)
        .await;
    assert!(!fetched.asked);
    assert_eq!(fetched.results[0].1, Err(PictureFailure::Limited));
}

#[tokio::test]
async fn one_site_gets_a_limited_number_of_requests_a_minute() {
    let site = Site::start(vec![("/a.png", ok(PNG))]).await;
    let dns = FixedDns::new();
    dns.set("victim.test", &[ip("127.0.0.1")]);
    dns.set("other.test", &[ip("127.0.0.1")]);
    let f = quick_fetcher(
        &dns,
        &site,
        Rules {
            host_per_minute: 3,
            ..quick()
        },
    );
    // Two loads (of two people) at one site share its minute.
    for _ in 0..2 {
        let fetched = f
            .fetch_all(
                vec![
                    site.url("victim.test", "/a.png?1"),
                    site.url("victim.test", "/a.png?2"),
                ],
                1 << 20,
                1 << 20,
                MESSAGE_REQUESTS,
            )
            .await;
        assert!(fetched.asked);
    }
    assert_eq!(site.heads().len(), 3);
    // Another site is not affected.
    let fetched = f
        .fetch_all(
            vec![site.url("other.test", "/a.png")],
            1 << 20,
            1 << 20,
            MESSAGE_REQUESTS,
        )
        .await;
    assert_eq!(fetched.results[0].1.as_deref(), Ok(PNG));
    assert_eq!(f.hosts.len(), 2);
}

#[test]
fn a_redirect_from_https_to_http_is_refused() {
    let url = |s: &str| url::Url::parse(s).unwrap();
    assert!(!redirect_allowed(
        &url("https://pics.example/a.png"),
        &url("http://pics.example/a.png")
    ));
    assert!(redirect_allowed(
        &url("https://pics.example/a.png"),
        &url("https://cdn.example/a.png")
    ));
    assert!(redirect_allowed(
        &url("http://pics.example/a.png"),
        &url("https://pics.example/a.png")
    ));
    assert!(redirect_allowed(
        &url("http://pics.example/a.png"),
        &url("http://cdn.example/a.png")
    ));
}

#[tokio::test]
async fn the_operator_deny_list_only_adds_refusals() {
    // Bad syntax is refused with the entry named.
    for bad in ["nope", "10.0.0.1/33", "1.2.3.4, x", "[::1", "1.2.3.4/"] {
        let err = PictureDenyList::parse(bad).unwrap_err().to_string();
        assert!(err.contains("images deny list"), "{bad}: {err}");
    }
    assert!(PictureDenyList::parse("").unwrap().is_empty());
    assert!(PictureDenyList::parse(" , ").unwrap().is_empty());
    let deny = PictureDenyList::parse("203.0.114.7, 198.51.0.0/16 ,2001:4860::/32").unwrap();
    for listed in [
        "203.0.114.7",
        "198.51.7.8",
        "::ffff:203.0.114.7",
        "64:ff9b::cb00:7207", // NAT64 of 203.0.114.7
        "2002:cb00:7207::1",  // 6to4 of 203.0.114.7
        "2001:4860::8888",
    ] {
        assert!(deny.contains(ip(listed)), "{listed}");
    }
    for other in ["203.0.114.8", "8.8.8.8", "2606:4700::1111"] {
        assert!(!deny.contains(ip(other)), "{other}");
    }
    // Listing a public address refuses it; listing nothing private allows
    // anything private.
    let production = Fetcher::default().with_deny(deny);
    assert!(!production.address_allowed(ip("203.0.114.7"), 443));
    assert!(production.address_allowed(ip("8.8.8.8"), 443));
    assert!(!production.address_allowed(ip("10.0.0.1"), 443));
    // The test listener itself, once listed, is refused before any request.
    let site = Site::start(vec![("/a.png", ok(PNG))]).await;
    let dns = FixedDns::new();
    dns.set("pics.test", &[ip("127.0.0.1")]);
    let f = Fetcher::for_tests(None, Resolver::Fixed(Arc::clone(&dns)), Some(site.port))
        .with_deny(PictureDenyList::parse("127.0.0.0/8").unwrap());
    assert_eq!(
        one(&f, &site.url("pics.test", "/a.png"), 1 << 20).await,
        Err(PictureFailure::Unreachable)
    );
    assert!(site.heads().is_empty(), "nothing was requested");
}

#[test]
fn each_owner_has_a_budget_of_requests_a_minute() {
    let budget = OwnerBudget::new(5);
    assert_eq!(budget.left(&owner("alice")), 5);
    budget.spend(&owner("alice"), 3);
    assert_eq!(budget.left(&owner("alice")), 2);
    budget.spend(&owner("alice"), 9);
    assert_eq!(budget.left(&owner("alice")), 0);
    assert_eq!(budget.left(&owner("bob")), 5);
    assert_eq!(
        OwnerBudget::default().left(&owner("carol")),
        OWNER_REQUESTS_PER_MINUTE
    );
}

#[test]
fn the_listed_addresses_are_capped_in_bytes() {
    let long = "x".repeat(1500);
    let html: String = (0..40)
        .map(|i| {
            [
                "<img src=\"https://pics.example/",
                &i.to_string(),
                "/",
                &long,
                ".png\">",
            ]
            .concat()
        })
        .collect();
    let blocked = sanitized(&html, Vec::new());
    let listed = crate::html::listed_bytes(&blocked);
    assert!(listed <= crate::html::MAX_REMOTE_SOURCE_BYTES, "{listed}");
    assert!(blocked.remote_sources.len() < 40);
    assert_eq!(
        u32::try_from(blocked.remote_sources.len()).unwrap() + blocked.remote_images_over_limit,
        40
    );
}

fn limits() -> crate::html::HtmlLimits {
    crate::engine::EngineLimits::default().html_limits()
}

fn sanitized(html: &str, remote: Vec<(String, Vec<u8>)>) -> SafeHtml {
    sanitize_with(
        html,
        Vec::new(),
        remote,
        limits(),
        std::time::Instant::now() + Duration::from_secs(60),
    )
    .unwrap()
}

const NEWSLETTER: &str = "<p>Hi</p>\
    <img src=\"https://pics.example/logo.png#x\" alt=\"Logo\">\
    <img src=\"https://pics.example/logo.png\" alt=\"Logo again\">\
    <img src=\"//cdn.example/hero.gif\" alt=\"Hero\">\
    <img src=\"ftp://files.example/a.png\" alt=\"Ftp\">\
    <img src=\"https://user:pw@pics.example/b.png\" alt=\"Credentials\">\
    <img src=\"http://pics.example/vector.svg\" alt=\"Vector\">\
    <img src=\"cid:missing@example\" alt=\"Embedded\">";

#[test]
fn the_sanitiser_lists_the_fetchable_addresses_and_embeds_only_judged_pictures() {
    let blocked = sanitized(NEWSLETTER, Vec::new());
    assert_eq!(blocked.remote_images_blocked, 6);
    assert_eq!(blocked.images_removed, 1);
    assert_eq!(blocked.remote_images_loaded, 0);
    assert_eq!(
        blocked.remote_sources,
        vec![
            RemoteSource {
                address: "https://pics.example/logo.png".into(),
                images: 2
            },
            RemoteSource {
                address: "https://cdn.example/hero.gif".into(),
                images: 1
            },
            RemoteSource {
                address: "http://pics.example/vector.svg".into(),
                images: 1
            },
        ]
    );
    for remote in [
        "pics.example",
        "cdn.example",
        "files.example",
        "http:",
        "https:",
        "ftp:",
    ] {
        assert!(
            !blocked.html.contains(remote),
            "{remote} in {}",
            blocked.html
        );
    }
    let loaded = sanitized(
        NEWSLETTER,
        vec![
            ("https://pics.example/logo.png".into(), PNG.to_vec()),
            ("https://cdn.example/hero.gif".into(), GIF.to_vec()),
            // An SVG that came back is refused when judged, as an inline part.
            ("http://pics.example/vector.svg".into(), SVG.to_vec()),
            // An address that is not in the message changes nothing.
            ("https://elsewhere.example/x.png".into(), PNG.to_vec()),
        ],
    );
    assert_eq!(loaded.remote_images_loaded, 3);
    assert_eq!(loaded.remote_images_blocked, 3);
    assert_eq!(
        loaded.html.matches("src=\"data:image/png;base64,").count(),
        2
    );
    assert_eq!(
        loaded.html.matches("src=\"data:image/gif;base64,").count(),
        1
    );
    assert!(!loaded.html.contains("svg"));
    for remote in [
        "pics.example",
        "cdn.example",
        "files.example",
        "elsewhere",
        "http:",
        "https:",
    ] {
        assert!(!loaded.html.contains(remote), "{remote} in {}", loaded.html);
    }
}

#[test]
fn only_the_first_fifty_addresses_are_listed() {
    let html = (0..55).fold(String::new(), |mut html, i| {
        let image = format!(
            "<img src=\"https://pics.example/{i}.png\"><img src=\"https://pics.example/{i}.png\">"
        );
        html.push_str(&image);
        html
    });
    let blocked = sanitized(&html, Vec::new());
    assert_eq!(blocked.remote_sources.len(), MAX_PICTURES);
    assert!(blocked.remote_sources.iter().all(|s| s.images == 2));
    assert_eq!(blocked.remote_images_over_limit, 10);
    assert_eq!(blocked.remote_images_blocked, 110);
    // A picture for an address past the list is never used.
    let loaded = sanitized(
        &html,
        vec![("https://pics.example/54.png".into(), PNG.to_vec())],
    );
    assert_eq!(loaded.remote_images_loaded, 0);
}

#[test]
fn the_report_groups_reasons_and_counts_images() {
    let blocked = sanitized(NEWSLETTER, Vec::new());
    let failures = HashMap::from([
        (
            "https://cdn.example/hero.gif".to_owned(),
            PictureFailure::NotFound,
        ),
        (
            "http://pics.example/vector.svg".to_owned(),
            PictureFailure::NotPicture,
        ),
    ]);
    let loaded = sanitized(
        NEWSLETTER,
        vec![("https://pics.example/logo.png".into(), PNG.to_vec())],
    );
    let r = report(&blocked, &failures, Some(&loaded), true);
    assert_eq!(
        r,
        RemoteImagesReport {
            total: 6,
            loaded: 2,
            failed: 4,
            left_out: 0,
            // Two not fetchable at all (ftp, credentials): unreachable.
            reasons: vec![
                PictureFailure::NotFound,
                PictureFailure::NotPicture,
                PictureFailure::Unreachable
            ],
            asked: true,
        }
    );
    // Nothing failed: no reasons.
    let all = sanitized(
        "<img src=\"https://pics.example/a.png\">",
        vec![("https://pics.example/a.png".into(), PNG.to_vec())],
    );
    let blocked_one = sanitized("<img src=\"https://pics.example/a.png\">", Vec::new());
    let r = report(&blocked_one, &HashMap::new(), Some(&all), true);
    assert_eq!((r.total, r.loaded, r.failed), (1, 1, 0));
    assert!(r.reasons.is_empty(), "{:?}", r.reasons);
    // Fetched, but the document could not be made with it: too large.
    let r = report(&blocked_one, &HashMap::new(), None, true);
    assert_eq!(r.reasons, vec![PictureFailure::TooLarge]);
    assert_eq!(r.failed, 1);
}

fn owner(name: &str) -> OwnerId {
    OwnerId::new(name).unwrap()
}

fn kept(who: &str, message: i64) -> Kept {
    Kept {
        owner: owner(who),
        message: MessageId(message),
        at: std::time::Instant::now(),
        pictures: HashMap::from([(
            "https://pics.example/a.png".to_owned(),
            Arc::new(PNG.to_vec()),
        )]),
        asked: true,
        document: Some(Arc::new(SafeHtml {
            html: format!("<p>{who}</p>"),
            ..SafeHtml::default()
        })),
    }
}

#[test]
fn kept_loads_belong_to_one_owner_and_are_bounded() {
    let loads = KeptLoads::default();
    loads.put(kept("alice", 1), loads.epoch());
    assert!(loads.document(&owner("bob"), MessageId(1)).is_none());
    assert_eq!(
        loads.document(&owner("alice"), MessageId(1)).unwrap().html,
        "<p>alice</p>"
    );
    assert!(loads.take(&owner("bob"), MessageId(1)).is_none());
    for m in 2..10 {
        loads.put(kept("alice", m), loads.epoch());
    }
    assert_eq!(loads.len(), KEPT_LOADS_PER_OWNER);
    assert!(
        loads.document(&owner("alice"), MessageId(1)).is_none(),
        "oldest dropped"
    );
    assert!(loads.take(&owner("alice"), MessageId(9)).is_some());
    assert!(
        loads.document(&owner("alice"), MessageId(9)).is_none(),
        "taken"
    );
    let mut old = kept("carol", 1);
    old.at = std::time::Instant::now()
        .checked_sub(KEEP_FOR + Duration::from_secs(1))
        .unwrap();
    loads.put(old, loads.epoch());
    assert!(
        loads.document(&owner("carol"), MessageId(1)).is_none(),
        "expired"
    );
}

#[test]
fn one_load_per_owner_at_a_time() {
    let claims = LoadClaims::default();
    let first = claims.claim(&owner("alice")).unwrap();
    assert!(claims.claim(&owner("alice")).is_none());
    assert!(claims.claim(&owner("bob")).is_some());
    drop(first);
    assert!(claims.claim(&owner("alice")).is_some());
}

// ------------------------------------------------------------ the engine

mod engine {
    use super::*;
    use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
    use crate::engine::{Engine, Scope};
    use crate::error::Error;
    use crate::imap::fake::{FakeConfig, FakeMailbox, FakeServer};
    use crate::imap::session::Connector;
    use crate::model::{FolderRole, HtmlOutcome, MessageSummary, Paging};
    use crate::secret::Secret;
    use crate::smtp::client::SmtpConnector;
    use crate::tls::TlsSource;

    fn newsletter(port: u16) -> Vec<u8> {
        format!(
            "From: News <news@example.org>\r\n\
To: ada@example.org\r\n\
Subject: News\r\n\
Date: Mon, 03 Jun 2024 10:00:00 +0000\r\n\
Message-ID: <news-{port}@example.org>\r\n\
MIME-Version: 1.0\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<p>News</p><img src=\"http://127.0.0.1:{port}/a.png\" alt=\"A\">\
<img src=\"http://127.0.0.1:{port}/flaky.png\" alt=\"B\">\
<img src=\"http://127.0.0.1:{port}/a.png\" alt=\"A again\">\r\n"
        )
        .into_bytes()
    }

    struct Setup {
        account: crate::model::AccountId,
        server: FakeServer,
        engine: Scope,
        site: Site,
    }

    async fn setup(replies: Vec<(&'static str, Reply)>) -> Setup {
        let site = Site::start(replies).await;
        let config = FakeConfig::default();
        let password = config.password.clone();
        let server = FakeServer::start(config).await;
        server.with(|s| s.mailboxes.push(FakeMailbox::new("Spam", None)));
        let engine = Engine::with_fetcher(
            Connector::for_tests(TlsSource::Platform, true),
            SmtpConnector::for_tests(TlsSource::Platform, false),
            Fetcher::for_tests(None, crate::net::Resolver::default(), Some(site.port)),
        );
        let mut account = AccountConfig::mailcow("Ada", "ada@example.org", "127.0.0.1");
        account.imap = ServerEndpoint::new("127.0.0.1", server.port, TransportSecurity::None);
        let account = engine
            .add_account(account, Secret::from(password.as_str()))
            .await
            .unwrap()
            .id;
        Setup {
            account,
            server,
            engine,
            site,
        }
    }

    impl Setup {
        async fn add(&self, folder: &str, raw: &[u8]) -> MessageSummary {
            let uid = self.server.add_raw(folder, raw);
            self.engine.sync_account(self.account).await.unwrap();
            let folders = self.engine.list_folders(self.account).await.unwrap();
            let folder = folders.iter().find(|f| f.name == folder).unwrap();
            if folder.name == "Spam" {
                assert_eq!(folder.role, Some(FolderRole::Junk));
            }
            let folder = folder.id;
            let page = self
                .engine
                .list_conversations(folder, Paging::first(10))
                .await
                .unwrap();
            for c in page.items {
                let conversation = self.engine.conversation(c.id).await.unwrap();
                if let Some(m) = conversation
                    .messages
                    .into_iter()
                    .find(|m| m.folder_id == folder && m.uid == uid)
                {
                    return m;
                }
            }
            panic!("no message {uid}");
        }
    }

    fn shown(outcome: HtmlOutcome) -> SafeHtml {
        match outcome {
            HtmlOutcome::Shown(safe) => safe,
            other => panic!("not shown: {other:?}"),
        }
    }

    #[tokio::test]
    async fn load_images_fetches_once_keeps_the_document_and_tries_only_failures_again() {
        let s = setup(vec![("/a.png", ok(PNG))]).await;
        let id = s.add("INBOX", &newsletter(s.site.port)).await.id;
        // Blocked by default; the document with images is the blocked one
        // until something is loaded, and showing fetches nothing.
        let before = shown(s.engine.render_html_with_images(id).await.unwrap().outcome);
        assert_eq!(before.remote_images_blocked, 3);
        assert!(!before.html.contains("127.0.0.1"));
        assert!(s.site.heads().is_empty(), "nothing fetched by showing");

        let report = s.engine.load_remote_images(id).await.unwrap();
        assert_eq!(
            report,
            RemoteImagesReport {
                total: 3,
                loaded: 2,
                failed: 1,
                left_out: 0,
                reasons: vec![PictureFailure::NotFound],
                asked: true,
            }
        );
        // One request per distinct address.
        assert_eq!(s.site.heads().len(), 2);
        let with = shown(s.engine.render_html_with_images(id).await.unwrap().outcome);
        assert_eq!(with.remote_images_loaded, 2);
        assert_eq!(with.html.matches("data:image/png;base64,").count(), 2);
        assert!(!with.html.contains("127.0.0.1"));
        // The plain document stays blocked.
        let plain = shown(s.engine.render_html(id).await.unwrap().outcome);
        assert_eq!(plain.remote_images_loaded, 0);

        // Try Again: only the picture that failed is asked for.
        let again = s.engine.load_remote_images(id).await.unwrap();
        assert_eq!((again.loaded, again.failed), (2, 1));
        let heads = s.site.heads();
        assert_eq!(heads.len(), 3);
        assert!(heads[2].starts_with("GET /flaky.png "), "{}", heads[2]);

        // Removing the account drops the kept pictures at once.
        assert_eq!(s.engine.kept_loads_for_tests(), 1);
        s.engine.remove_account(s.account).await.unwrap();
        assert_eq!(s.engine.kept_loads_for_tests(), 0);
    }

    #[test]
    fn a_forgotten_owner_keeps_nothing_from_a_load_that_was_running() {
        let loads = KeptLoads::default();
        loads.put(kept("alice", 1), loads.epoch());
        loads.put(kept("bob", 1), loads.epoch());
        let started = loads.epoch();
        loads.forget_owner(&owner("alice"));
        assert!(loads.document(&owner("alice"), MessageId(1)).is_none());
        assert!(loads.document(&owner("bob"), MessageId(1)).is_some());
        // A load that started before keeps nothing.
        loads.put(kept("alice", 2), started);
        assert!(loads.document(&owner("alice"), MessageId(2)).is_none());
        loads.put(kept("alice", 2), loads.epoch());
        assert!(loads.document(&owner("alice"), MessageId(2)).is_some());
    }

    #[tokio::test]
    async fn images_are_never_loaded_in_junk() {
        let s = setup(vec![("/a.png", ok(PNG))]).await;
        let message = s.add("Spam", &newsletter(s.site.port)).await;
        let err = s.engine.load_remote_images(message.id).await.unwrap_err();
        assert!(matches!(err.cause(), Error::Refused(_)), "{err:?}");
        assert!(s.site.heads().is_empty(), "nothing was asked of the site");
        let html = shown(
            s.engine
                .render_html_with_images(message.id)
                .await
                .unwrap()
                .outcome,
        );
        assert_eq!(html.remote_images_loaded, 0);
    }

    #[tokio::test]
    async fn a_message_without_remote_images_asks_nobody() {
        let s = setup(Vec::new()).await;
        let raw = b"From: a@example.org\r\nTo: ada@example.org\r\nSubject: Plain\r\n\
Message-ID: <plain@example.org>\r\nMIME-Version: 1.0\r\n\
Content-Type: text/html; charset=utf-8\r\n\r\n<p>Nothing remote</p>\r\n";
        let message = s.add("INBOX", raw).await;
        let report = s.engine.load_remote_images(message.id).await.unwrap();
        assert_eq!(report, RemoteImagesReport::default());
        assert!(s.site.heads().is_empty(), "nothing was requested");
    }
}
