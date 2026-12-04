use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;

use super::*;

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

#[test]
fn addresses_are_classified() {
    use AddressClass::{
        Broadcast, LinkLocal, Loopback, Metadata, Multicast, Private, Public, Reserved, Shared,
        Unspecified,
    };
    let table: &[(&str, AddressClass)] = &[
        // IPv4
        ("1.1.1.1", Public),
        ("8.8.8.8", Public),
        ("0.0.0.0", Unspecified),
        ("0.1.2.3", Reserved),
        ("10.0.0.1", Private),
        ("100.64.0.1", Shared),
        ("100.127.255.254", Shared),
        ("100.128.0.1", Public),
        ("127.0.0.1", Loopback),
        ("127.255.255.254", Loopback),
        ("169.254.1.1", LinkLocal),
        ("169.254.169.254", Metadata),
        ("169.254.170.2", Metadata),
        ("100.100.100.200", Metadata),
        ("192.0.0.192", Metadata),
        ("172.16.0.1", Private),
        ("172.31.255.255", Private),
        ("172.32.0.1", Public),
        ("192.0.2.1", Reserved),
        ("192.168.1.1", Private),
        ("198.18.0.1", Reserved),
        ("224.0.0.1", Multicast),
        ("239.255.255.250", Multicast),
        ("240.0.0.1", Reserved),
        ("255.255.255.255", Broadcast),
        // IPv6
        ("2606:4700:4700::1111", Public),
        ("::", Unspecified),
        ("::1", Loopback),
        ("fe80::1", LinkLocal),
        ("febf::1", LinkLocal),
        ("fec0::1", Private),
        ("fc00::1", Private),
        ("fd12:3456::1", Private),
        ("fd00:ec2::254", Metadata),
        ("ff02::1", Multicast),
        ("2001:db8::1", Reserved),
        ("2001::1", Reserved), // Teredo
        ("100::1", Reserved),
        ("3fff::1", Reserved),
        ("4000::1", Reserved), // outside 2000::/3
        // IPv6 forms embedding IPv4
        ("::ffff:127.0.0.1", Loopback),
        ("::ffff:10.1.2.3", Private),
        ("::ffff:169.254.169.254", Metadata),
        ("::ffff:8.8.8.8", Public),
        ("::127.0.0.1", Loopback),        // IPv4-compatible
        ("::10.0.0.1", Private),          // IPv4-compatible
        ("64:ff9b::7f00:1", Loopback),    // NAT64 of 127.0.0.1
        ("64:ff9b::a9fe:a9fe", Metadata), // NAT64 of 169.254.169.254
        ("64:ff9b::808:808", Public),
        ("64:ff9b:1::1", Private),     // local-use NAT64
        ("2002:7f00:1::1", Loopback),  // 6to4 of 127.0.0.1
        ("2002:c0a8:101::1", Private), // 6to4 of 192.168.1.1
        ("2002:808:808::1", Public),
    ];
    for (addr, class) in table {
        assert_eq!(classify(ip(addr)), *class, "{addr}");
    }
}

#[test]
fn server_policy_refuses_everything_but_public_addresses() {
    let server = ConnectPolicy::server();
    assert!(server
        .check_address("mail.example.org", ip("8.8.8.8"))
        .is_ok());
    for addr in [
        "127.0.0.1",
        "10.0.0.1",
        "192.168.0.10",
        "172.20.0.1",
        "100.64.1.1",
        "169.254.169.254",
        "169.254.10.10",
        "0.0.0.0",
        "224.0.0.1",
        "255.255.255.255",
        "::1",
        "::",
        "fe80::1",
        "fd00::1",
        "ff02::1",
        "::ffff:127.0.0.1",
        "::ffff:192.168.1.1",
        "64:ff9b::a00:1",
        "2002:a00:1::1",
        "fd00:ec2::254",
        "2001:db8::1",
    ] {
        let err = server
            .check_address("mail.example.org", ip(addr))
            .unwrap_err();
        assert!(matches!(err, Error::PolicyDenied(_)), "{addr}: {err:?}");
    }
}

#[test]
fn desktop_policy_allows_local_servers_but_never_unusable_addresses() {
    let desktop = ConnectPolicy::desktop();
    for addr in [
        "127.0.0.1",
        "192.168.1.5",
        "::1",
        "fd00::1",
        "169.254.169.254",
        "8.8.8.8",
    ] {
        assert!(desktop.check_address("h", ip(addr)).is_ok(), "{addr}");
    }
    for addr in ["0.0.0.0", "::", "224.0.0.1", "ff02::1", "255.255.255.255"] {
        assert!(desktop.check_address("h", ip(addr)).is_err(), "{addr}");
    }
    assert!(desktop.check_port(2525).is_ok());
    assert!(desktop.check_port(0).is_err());
}

#[test]
fn server_policy_allows_only_standard_ports_plus_extras() {
    let server = ConnectPolicy::server();
    for port in STANDARD_MAIL_PORTS {
        assert!(server.check_port(port).is_ok(), "{port}");
    }
    for port in [0, 22, 25, 80, 443, 2525, 6379] {
        assert!(server.check_port(port).is_err(), "{port}");
    }
    let server = server.allow_port(2525).unwrap();
    assert!(server.check_port(2525).is_ok());
    assert!(server.check_port(25).is_err());
    assert!(ConnectPolicy::server().allow_port(0).is_err());
}

#[test]
fn endpoint_entries_allow_one_host_and_port_only() {
    let policy = ConnectPolicy::server()
        .allow_endpoint("Mail.Example.org.", 2993, false)
        .unwrap()
        .allow_endpoint("10.0.0.5", 1143, false)
        .unwrap()
        .allow_endpoint("mail.internal", 993, true)
        .unwrap();
    // The extra port is allowed for that host only.
    assert!(policy.check_endpoint_port("mail.example.org", 2993).is_ok());
    assert!(policy.check_endpoint_port("other.example", 2993).is_err());
    assert!(policy.check_endpoint_port("10.0.0.5", 1143).is_ok());
    assert!(policy.check_endpoint_port("10.0.0.6", 1143).is_err());
    // A public name without the private-network statement stays vetted: it may
    // not resolve to a private address.
    assert!(policy
        .check_endpoint_address("mail.example.org", 2993, ip("8.8.8.8"))
        .is_ok());
    assert!(policy
        .check_endpoint_address("mail.example.org", 2993, ip("10.0.0.9"))
        .is_err());
    // An address entry allows exactly that address, on that port.
    assert!(policy
        .check_endpoint_address("10.0.0.5", 1143, ip("10.0.0.5"))
        .is_ok());
    assert!(policy
        .check_endpoint_address("10.0.0.5", 993, ip("10.0.0.5"))
        .is_err());
    // A name stated to be on a private network may resolve to private
    // addresses, on its port only, and never to metadata addresses.
    assert!(policy
        .check_endpoint_address("mail.internal", 993, ip("172.16.0.4"))
        .is_ok());
    assert!(policy
        .check_endpoint_address("mail.internal", 143, ip("172.16.0.4"))
        .is_err());
    assert!(policy
        .check_endpoint_address("mail.internal", 993, ip("169.254.169.254"))
        .is_err());
    assert!(policy
        .check_endpoint_address("mail.internal", 993, ip("0.0.0.0"))
        .is_err());
    // An address entry naming a metadata address does not allow it, with or
    // without the private-network statement (IPv4 and IPv6).
    for (named, private) in [
        ("169.254.169.254", false),
        ("169.254.169.254", true),
        ("fd00:ec2::254", true),
        ("[fd00:ec2::254]", false),
        ("100.100.100.200", true),
    ] {
        let p = ConnectPolicy::server()
            .allow_endpoint(named, 443, private)
            .unwrap();
        let bare = named.trim_start_matches('[').trim_end_matches(']');
        assert!(
            p.check_connect(named, 443, ip(bare)).is_err(),
            "{named} private={private}"
        );
    }
    assert!(crate::is_cloud_metadata(ip("::ffff:169.254.169.254")));
    assert!(!crate::is_cloud_metadata(ip("10.0.0.5")));
    assert!(crate::is_cloud_metadata(ip("64:ff9b::a9fe:a9fe")));
}

#[test]
fn the_local_use_nat64_prefix_embedding_metadata_is_metadata() {
    // 169.254.169.254 (a9.fe.a9.fe) and 100.100.100.200 (64.64.64.c8) in every
    // RFC 6052 layout of 64:ff9b:1::/48; octet 8 (the `u` octet) is skipped.
    for metadata in [
        "64:ff9b:1::a9fe:a9fe",       // /96
        "64:ff9b:1:0:0:0:6464:64c8",  // /96, Alibaba Cloud
        "64:ff9b:1:abcd::a9fe:a9fe",  // /96 inside a longer local prefix
        "64:ff9b:1:0:a9:fea9:fe00:0", // /64
        "64:ff9b:1:00a9:00fe:a9fe::", // /56
        "64:ff9b:1:a9fe:00a9:fe00::", // /48
        "64:ff9b:1:6464:0064:c800::", // /48, Alibaba Cloud
    ] {
        assert!(crate::is_cloud_metadata(ip(metadata)), "{metadata}");
        // A host stated to be on a private network still never reaches it.
        let p = ConnectPolicy::server()
            .allow_endpoint("idp.example.com", 443, true)
            .unwrap();
        assert!(
            p.check_connect("idp.example.com", 443, ip(metadata))
                .is_err(),
            "{metadata} allowed on a private network"
        );
    }
    let p = ConnectPolicy::server()
        .allow_endpoint("idp.example.com", 443, true)
        .unwrap();
    assert!(p
        .check_connect("idp.example.com", 443, ip("64:ff9b:1::a00:1"))
        .is_ok());
    // Other addresses in it stay private.
    for private in ["64:ff9b:1::1", "64:ff9b:1::a00:1", "64:ff9b:1::c0a8:101"] {
        assert!(!crate::is_cloud_metadata(ip(private)), "{private}");
        assert_eq!(classify(ip(private)), AddressClass::Private, "{private}");
    }
    // One that may stand for a link-local host (169.254.0.0 in the /48
    // layout) is link-local, not private.
    assert_eq!(classify(ip("64:ff9b:1:a9fe::")), AddressClass::LinkLocal);
    assert!(ConnectPolicy::server()
        .allow_endpoint("x", 0, false)
        .is_err());
    assert!(ConnectPolicy::server()
        .allow_endpoint("bad host", 993, false)
        .is_err());
}

#[test]
fn the_local_use_nat64_prefix_takes_the_strictest_class_it_may_stand_for() {
    use AddressClass::{LinkLocal, Loopback, Multicast, Reserved, Shared};
    for (addr, class) in [
        ("64:ff9b:1::7f00:1", Loopback),     // /96: 127.0.0.1
        ("64:ff9b:1:7f00:0001::", Loopback), // /48: 127.0.1.0 (u octet skipped)
        ("64:ff9b:1:0:7f:0:1:0", Loopback),  // /64: 127.0.0.0
        ("64:ff9b:1::a9fe:1", LinkLocal),    // /96: 169.254.0.1
        ("64:ff9b:1::6440:1", Shared),       // /96: 100.64.0.1
        ("64:ff9b:1::e000:1", Multicast),    // /96: 224.0.0.1
        ("64:ff9b:1::c000:201", Reserved),   // /96: 192.0.2.1
    ] {
        assert_eq!(classify(ip(addr)), class, "{addr}");
    }
    // Detection never contacts them, even on a stated private network; the
    // mail paths' private-network endpoint rule still applies as before
    // (it allows every class but public and metadata), and a stricter class
    // than "private" never makes an address public.
    let p = ConnectPolicy::server();
    for addr in [
        "64:ff9b:1::7f00:1",
        "64:ff9b:1::a9fe:1",
        "64:ff9b:1::e000:1",
    ] {
        assert!(
            p.check_connect("mail.example.com", 993, ip(addr)).is_err(),
            "{addr}"
        );
    }
    // A multicast form is never allowed, whatever the endpoint entry says.
    let private = ConnectPolicy::server()
        .allow_endpoint("mail.example.com", 993, true)
        .unwrap();
    assert!(private
        .check_connect("mail.example.com", 993, ip("64:ff9b:1::e000:1"))
        .is_err());
    assert!(private
        .check_connect("mail.example.com", 993, ip("64:ff9b:1::a00:1"))
        .is_ok());
}

#[test]
fn allow_list_overrides_by_name_address_and_network() {
    let policy = ConnectPolicy::server()
        .allow_host("Mail.Internal.Example.")
        .unwrap()
        .allow_host("10.0.0.5")
        .unwrap()
        .allow_host("192.168.10.0/24")
        .unwrap()
        .allow_host("[fd12::7]")
        .unwrap()
        .allow_host("169.254.0.0/16")
        .unwrap();
    // By host name (case and trailing dot do not matter), any address but metadata.
    assert!(policy
        .check_address("mail.internal.example", ip("172.16.5.5"))
        .is_ok());
    assert!(policy
        .check_address("MAIL.internal.example.", ip("::1"))
        .is_ok());
    assert!(policy
        .check_address("mail.internal.example", ip("169.254.169.254"))
        .is_err());
    assert!(policy
        .check_address("other.example", ip("172.16.5.5"))
        .is_err());
    // By address, also as IPv4-mapped IPv6.
    assert!(policy.check_address("x", ip("10.0.0.5")).is_ok());
    assert!(policy.check_address("x", ip("::ffff:10.0.0.5")).is_ok());
    assert!(policy.check_address("x", ip("10.0.0.6")).is_err());
    assert!(policy.check_address("x", ip("fd12::7")).is_ok());
    // By network.
    assert!(policy.check_address("x", ip("192.168.10.200")).is_ok());
    assert!(policy.check_address("x", ip("192.168.11.1")).is_err());
    // A network covering a metadata address does not allow it...
    assert!(policy.check_address("x", ip("169.254.1.1")).is_ok());
    assert!(policy.check_address("x", ip("169.254.169.254")).is_err());
    // ...only an entry for exactly that address does.
    let exact = ConnectPolicy::server()
        .allow_host("169.254.169.254")
        .unwrap();
    assert!(exact.check_address("x", ip("169.254.169.254")).is_ok());
    // Never: unspecified, multicast, broadcast.
    let all = ConnectPolicy::server()
        .allow_host("0.0.0.0/0")
        .unwrap()
        .allow_host("::/0")
        .unwrap();
    for addr in ["0.0.0.0", "224.0.0.1", "255.255.255.255", "::", "ff02::1"] {
        assert!(all.check_address("x", ip(addr)).is_err(), "{addr}");
    }
}

#[test]
fn malformed_allow_list_entries_are_refused() {
    for bad in [
        "",
        "  ",
        "10.0.0.0/33",
        "fd00::/129",
        "10.0.0.0/",
        "10.0.0.0/x",
        "[fd00::1",
        "host name",
        "a/b",
        "mail.example.org:993",
    ] {
        assert!(
            ConnectPolicy::server().allow_host(bad).is_err(),
            "accepted {bad:?}"
        );
    }
}

fn dialer(policy: ConnectPolicy, dns: &Arc<FixedDns>) -> Dialer {
    Dialer::with_resolver(policy, Resolver::Fixed(dns.clone()))
}

#[tokio::test]
async fn a_host_with_mixed_public_and_private_addresses_is_refused_whole() {
    let dns = FixedDns::new();
    dns.set("mixed.example", &[ip("8.8.8.8"), ip("10.0.0.1")]);
    let dialer = dialer(ConnectPolicy::server(), &dns);
    let err = dialer
        .connect("mixed.example", 993, Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::PolicyDenied(_)), "{err:?}");
    // Order does not matter.
    dns.set("mixed.example", &[ip("::ffff:127.0.0.1"), ip("8.8.8.8")]);
    let err = dialer
        .vet("mixed.example", 993, Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::PolicyDenied(_)), "{err:?}");
}

#[tokio::test]
async fn a_host_required_public_is_vetted_at_each_connection_on_the_desktop_too() {
    // A looked-up server without the private-network tick: public at the
    // lookup, private (or this computer) when connected to.
    let dns = FixedDns::new();
    dns.set("imap.example.test", &[ip("8.8.8.8")]);
    let policy = ConnectPolicy::desktop().require_public("IMAP.example.test.");
    assert!(policy.requires_public("imap.example.test"));
    let dialer = dialer(policy.clone(), &dns);
    let vetted = dialer
        .vet("imap.example.test", 993, Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(vetted.len(), 1);
    for private in ["10.0.0.5", "192.168.1.1", "127.0.0.1", "::1", "fd12::5"] {
        dns.set("imap.example.test", &[ip("8.8.8.8"), ip(private)]);
        let err = dialer
            .vet("imap.example.test", 993, Duration::from_secs(5))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::PolicyDenied(_)), "{private}: {err:?}");
    }
    // Other hosts keep the desktop's rules; the rule can be taken back.
    dns.set("home.example.test", &[ip("192.168.1.1")]);
    assert!(dialer
        .vet("home.example.test", 993, Duration::from_secs(5))
        .await
        .is_ok());
    dialer.set_policy(policy.without_required_public("imap.example.test"));
    assert!(dialer
        .vet("imap.example.test", 993, Duration::from_secs(5))
        .await
        .is_ok());
    // On the server preset an endpoint entry allowing private addresses
    // does not lift it either.
    let server = ConnectPolicy::server()
        .allow_endpoint("imap.example.test", 993, true)
        .unwrap()
        .require_public("imap.example.test");
    let err = dialer_check(&server, "imap.example.test", ip("10.0.0.5"));
    assert!(matches!(err, Some(Error::PolicyDenied(_))), "{err:?}");
    // IP addresses are not names: nothing is added.
    assert!(!ConnectPolicy::desktop()
        .require_public("10.0.0.5")
        .requires_public("10.0.0.5"));
}

#[test]
fn public_only_holds_are_counted_per_host_and_survive_a_new_policy() {
    // Sec N3: two adds of one looked-up host; the first one ending (or being
    // stopped) must not lift the second one's requirement.
    let dns = FixedDns::new();
    let dialer = dialer(ConnectPolicy::desktop(), &dns);
    let first = vec![
        "IMAP.example.test.".to_owned(),
        "smtp.example.test".to_owned(),
    ];
    let second = vec!["imap.example.test".to_owned()];
    dialer.hold_public(&first);
    dialer.hold_public(&second);
    assert!(dialer.policy().requires_public("imap.example.test"));
    dialer.release_public(&first);
    assert!(dialer.policy().requires_public("imap.example.test"));
    assert!(!dialer.policy().requires_public("smtp.example.test"));
    // Setting a policy keeps the holds.
    dialer.set_policy(ConnectPolicy::desktop());
    assert!(dialer.policy().requires_public("imap.example.test"));
    dialer.release_public(&second);
    assert!(!dialer.policy().requires_public("imap.example.test"));
    // A release without a hold changes nothing; repeats in one hold count once;
    // IP addresses and empty names are not held.
    dialer.release_public(&second);
    let twice = vec!["a.example.test".to_owned(), "A.example.test".to_owned()];
    dialer.hold_public(&twice);
    dialer.release_public(&["a.example.test".to_owned()]);
    assert!(!dialer.policy().requires_public("a.example.test"));
    dialer.hold_public(&["10.0.0.5".to_owned(), String::new()]);
    assert_eq!(*dialer.policy(), ConnectPolicy::desktop());
}

fn dialer_check(policy: &ConnectPolicy, host: &str, addr: IpAddr) -> Option<Error> {
    policy.check_connect(host, 993, addr).err()
}

#[tokio::test]
async fn a_refused_port_needs_no_lookup() {
    let dns = FixedDns::new();
    dns.set("mail.example", &[ip("8.8.8.8")]);
    let dialer = dialer(ConnectPolicy::server(), &dns);
    let err = dialer
        .connect("mail.example", 6379, Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::PolicyDenied(_)), "{err:?}");
    assert_eq!(dns.lookups(), 0);
}

#[tokio::test]
async fn ip_literals_are_vetted_too() {
    let dialer = Dialer::new(ConnectPolicy::server());
    for host in ["127.0.0.1", "::1", "169.254.169.254", "10.1.1.1"] {
        let err = dialer
            .connect(host, 993, Duration::from_secs(5))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::PolicyDenied(_)), "{host}: {err:?}");
    }
}

#[tokio::test]
async fn connects_to_the_vetted_address_after_one_lookup() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let dns = FixedDns::new();
    dns.set("mail.internal.example", &[addr.ip()]);
    let policy = ConnectPolicy::server()
        .allow_host("mail.internal.example")
        .unwrap()
        .allow_port(addr.port())
        .unwrap();
    let dialer = dialer(policy, &dns);
    let accept = tokio::spawn(async move { listener.accept().await.unwrap().1 });
    let tcp = dialer
        .connect("mail.internal.example", addr.port(), Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(tcp.peer_addr().unwrap(), addr);
    let _client = accept.await.unwrap();
    assert_eq!(dns.lookups(), 1, "resolved exactly once");

    // The same name rebound to a metadata address is refused on the next connect.
    dns.set("mail.internal.example", &[ip("169.254.169.254")]);
    let err = dialer
        .connect("mail.internal.example", addr.port(), Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::PolicyDenied(_)), "{err:?}");
}

#[tokio::test]
async fn unknown_hosts_fail_as_io_errors() {
    let dns = FixedDns::new();
    let err = dialer(ConnectPolicy::server(), &dns)
        .connect("nowhere.example", 993, Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Io { .. }), "{err:?}");
}

#[tokio::test(start_paused = true)]
async fn connection_limits_per_owner_and_engine_wide() {
    let limiter = Arc::new(ConnectionLimiter::new(3, 2, Duration::from_secs(10)));
    let alice = OwnerId::new("user:alice").unwrap();
    let bob = OwnerId::new("user:bob").unwrap();
    let a1 = limiter.acquire(&alice).await.unwrap();
    let a2 = limiter.acquire(&alice).await.unwrap();
    // Alice is at her cap: the third waits, then fails as busy.
    let err = limiter.acquire(&alice).await.unwrap_err();
    assert!(matches!(err, Error::Busy(_)), "{err:?}");
    // Bob is not affected by Alice's cap, but by the engine-wide one.
    let b1 = limiter.acquire(&bob).await.unwrap();
    let err = limiter.acquire(&bob).await.unwrap_err();
    assert!(matches!(err, Error::Busy(_)), "global cap: {err:?}");
    // A waiter gets a slot as soon as one is released.
    let waiter = {
        let limiter = limiter.clone();
        let alice = alice.clone();
        tokio::spawn(async move { limiter.acquire(&alice).await })
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
    drop(a1);
    let a3 = waiter.await.unwrap().unwrap();
    drop((a2, a3, b1));
    assert_eq!(
        limiter.tracked_owners(),
        0,
        "per-owner entries are cleaned up"
    );
}

#[test]
fn embedded_v4_forms() {
    assert_eq!(
        embedded_v4("::ffff:1.2.3.4".parse::<Ipv6Addr>().unwrap()),
        Some(Ipv4Addr::new(1, 2, 3, 4))
    );
    assert_eq!(embedded_v4(Ipv6Addr::LOCALHOST), None);
    assert_eq!(embedded_v4(Ipv6Addr::UNSPECIFIED), None);
    assert_eq!(
        embedded_v4("2002:0102:0304::".parse::<Ipv6Addr>().unwrap()),
        Some(Ipv4Addr::new(1, 2, 3, 4))
    );
}
