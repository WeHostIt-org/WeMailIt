//! Client IP address resolution and trusted reverse proxies.
//!
//! By default the client IP is the TCP peer address and `X-Forwarded-For` is
//! **ignored**, because any client can send that header. When WeMailIt runs behind a
//! reverse proxy, list the proxy's addresses in `WEMAILIT_TRUSTED_PROXIES` (IP
//! addresses or CIDR ranges, comma separated). Then, if the peer is a trusted proxy,
//! `X-Forwarded-For` is read from right to left, skipping trusted addresses, and the
//! first untrusted address is the client. Malformed entries stop the walk at the last
//! trusted hop, which is never more permissive than ignoring the header.
//!
//! The resolved address is used for throttling and the audit log, never for
//! authorisation decisions.
//!
//! # Detecting a missing proxy configuration
//!
//! If a request arrives from a private or loopback peer that is *not* trusted and
//! carries forwarding headers (`X-Forwarded-For`, `Forwarded`, `X-Real-IP`), a
//! reverse proxy is almost certainly in front of WeMailIt without being listed: every
//! client then shares the proxy's per-address limits. [`looks_like_untrusted_proxy`]
//! detects this; the server logs a warning the first time it happens.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};

use anyhow::{bail, Context, Result};
use axum::http::HeaderMap;

/// An IP network in CIDR notation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpNet {
    addr: IpAddr,
    prefix: u8,
}

impl IpNet {
    /// Parses `1.2.3.4`, `10.0.0.0/8`, `::1` or `fd00::/8`.
    ///
    /// # Errors
    ///
    /// Fails on malformed input or a prefix longer than the address.
    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        let (addr, prefix) = match text.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (text, None),
        };
        let addr: IpAddr = addr
            .parse()
            .with_context(|| format!("{text:?} is not an IP address or CIDR range"))?;
        let addr = addr.to_canonical();
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(p) => p
                .parse::<u8>()
                .with_context(|| format!("{text:?} has an invalid prefix length"))?,
            None => max,
        };
        if prefix > max {
            bail!("{text:?} has a prefix longer than {max} bits");
        }
        Ok(Self { addr, prefix })
    }

    /// Whether `ip` is inside this network.
    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.addr, ip.to_canonical()) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let mask = u32::MAX
                    .checked_shl(32 - u32::from(self.prefix))
                    .unwrap_or(0);
                u32::from(net) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let mask = u128::MAX
                    .checked_shl(128 - u32::from(self.prefix))
                    .unwrap_or(0);
                u128::from(net) & mask == u128::from(ip) & mask
            }
            _ => false,
        }
    }
}

/// The reverse proxies whose `X-Forwarded-For` header is believed. Empty by default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedProxies(Vec<IpNet>);

impl TrustedProxies {
    /// Parses a comma-separated list. An empty string means none.
    ///
    /// # Errors
    ///
    /// Fails if any entry is malformed.
    pub fn parse(list: &str) -> Result<Self> {
        list.split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(IpNet::parse)
            .collect::<Result<Vec<_>>>()
            .map(Self)
    }

    /// Whether any proxies are trusted.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether `ip` is one of the trusted proxies.
    pub fn trusts(&self, ip: IpAddr) -> bool {
        self.0.iter().any(|n| n.contains(ip))
    }

    /// The entries that trust far more than a proxy: an IPv4 range as large as a
    /// whole private (RFC 1918) block or larger (`/16` or shorter, so it also
    /// covers `192.168.0.0/16`, `172.16.0.0/12` and `10.0.0.0/8`), or an IPv6
    /// range of a whole `/48` site or larger (such as `fc00::/7`). Every host in
    /// such a range could fake its client address. Logged as a warning at start.
    pub fn broad_entries(&self) -> Vec<String> {
        self.0
            .iter()
            .filter(|n| match n.addr {
                IpAddr::V4(_) => n.prefix <= 16,
                IpAddr::V6(_) => n.prefix <= 48,
            })
            .map(|n| format!("{}/{}", n.addr, n.prefix))
            .collect()
    }

    /// The client address for a request from `peer` with `headers`.
    pub fn client_ip(&self, peer: IpAddr, headers: &HeaderMap) -> IpAddr {
        let peer = peer.to_canonical();
        if !self.trusts(peer) {
            return peer;
        }
        let mut current = peer;
        // Several X-Forwarded-For headers are treated as one list, in order.
        let hops: Vec<&str> = headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .map(str::trim)
            .collect();
        for hop in hops.iter().rev() {
            let Some(ip) = parse_hop(hop) else {
                return current;
            };
            current = ip;
            if !self.trusts(ip) {
                return ip;
            }
        }
        current
    }
}

fn parse_hop(hop: &str) -> Option<IpAddr> {
    hop.parse::<IpAddr>()
        .ok()
        .or_else(|| hop.parse::<SocketAddr>().ok().map(|s| s.ip()))
        .map(|ip| ip.to_canonical())
}

/// The key under which an address is throttled: the address itself for IPv4, the
/// /64 network for IPv6 (one subscriber usually holds a whole /64).
pub fn throttle_key(ip: IpAddr) -> String {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => {
            let masked = u128::from(v6) & (u128::MAX << 64);
            format!("{}/64", Ipv6Addr::from(masked))
        }
    }
}

/// The coarser IPv6 throttling key: the /48 network, so a client with a routed
/// prefix (65 536 /64s in a /48) cannot multiply its limits. `None` for IPv4.
pub fn wide_throttle_key(ip: IpAddr) -> Option<String> {
    match ip.to_canonical() {
        IpAddr::V4(_) => None,
        IpAddr::V6(v6) => {
            let masked = u128::from(v6) & (u128::MAX << 80);
            Some(format!("{}/48", Ipv6Addr::from(masked)))
        }
    }
}

/// Loopback, private (RFC 1918), shared (RFC 6598), link-local or unique-local
/// addresses: where a reverse proxy on the same host or network connects from.
pub fn is_private_peer(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            v6.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

/// Request headers a reverse proxy adds to name the client.
pub const FORWARDING_HEADERS: [&str; 3] = ["x-forwarded-for", "forwarded", "x-real-ip"];

/// Whether a request from `peer` looks like it came through a reverse proxy that is
/// not listed in `trusted`: the peer is private or loopback, not trusted, and the
/// request carries forwarding headers.
pub fn looks_like_untrusted_proxy(
    trusted: &TrustedProxies,
    peer: IpAddr,
    headers: &HeaderMap,
) -> bool {
    let peer = peer.to_canonical();
    is_private_peer(peer)
        && !trusted.trusts(peer)
        && FORWARDING_HEADERS.iter().any(|h| headers.contains_key(*h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(xff: &[&str]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for v in xff {
            h.append("x-forwarded-for", HeaderValue::from_str(v).unwrap());
        }
        h
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn cidr_matching() {
        let n = IpNet::parse("10.0.0.0/8").unwrap();
        assert!(n.contains(ip("10.1.2.3")));
        assert!(!n.contains(ip("11.0.0.1")));
        assert!(n.contains(ip("::ffff:10.0.0.1")));
        assert!(IpNet::parse("0.0.0.0/0").unwrap().contains(ip("8.8.8.8")));
        assert!(IpNet::parse("fd00::/8").unwrap().contains(ip("fd12::1")));
        assert!(IpNet::parse("10.0.0.0/33").is_err());
        assert!(IpNet::parse("nonsense").is_err());
    }

    #[test]
    fn whole_private_blocks_and_larger_are_reported_as_broad() {
        let list = TrustedProxies::parse(
            "127.0.0.1,10.252.57.1,172.18.0.0/24,192.168.0.0/16,172.16.0.0/12,10.0.0.0/8,\
             0.0.0.0/0,fd12:3456:789a::/64,fc00::/7,::1",
        )
        .unwrap();
        assert_eq!(
            list.broad_entries(),
            [
                "192.168.0.0/16",
                "172.16.0.0/12",
                "10.0.0.0/8",
                "0.0.0.0/0",
                "fc00::/7"
            ]
        );
        assert_eq!(
            TrustedProxies::parse("10.252.57.1")
                .unwrap()
                .broad_entries(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn forwarded_for_is_ignored_without_trusted_proxies() {
        let none = TrustedProxies::default();
        assert_eq!(
            none.client_ip(ip("203.0.113.9"), &headers(&["1.1.1.1"])),
            ip("203.0.113.9")
        );
    }

    #[test]
    fn forwarded_for_from_trusted_proxy() {
        let t = TrustedProxies::parse("172.16.0.0/12, 10.0.0.5").unwrap();
        // Untrusted peer: header ignored.
        assert_eq!(
            t.client_ip(ip("198.51.100.1"), &headers(&["1.1.1.1"])),
            ip("198.51.100.1")
        );
        // Trusted peer: rightmost untrusted hop wins, spoofed left entries ignored.
        assert_eq!(
            t.client_ip(
                ip("172.17.0.1"),
                &headers(&["6.6.6.6, 203.0.113.7, 10.0.0.5"])
            ),
            ip("203.0.113.7")
        );
        // Multiple headers are concatenated in order.
        assert_eq!(
            t.client_ip(ip("172.17.0.1"), &headers(&["6.6.6.6", "203.0.113.8"])),
            ip("203.0.113.8")
        );
        // Garbage stops at the last trusted hop.
        assert_eq!(
            t.client_ip(
                ip("172.17.0.1"),
                &headers(&["203.0.113.7, garbage, 10.0.0.5"])
            ),
            ip("10.0.0.5")
        );
        // No header: the proxy itself.
        assert_eq!(
            t.client_ip(ip("172.17.0.1"), &HeaderMap::new()),
            ip("172.17.0.1")
        );
    }

    #[test]
    fn untrusted_proxy_detection() {
        let none = TrustedProxies::default();
        let fwd = headers(&["203.0.113.9"]);
        assert!(looks_like_untrusted_proxy(&none, ip("172.18.0.1"), &fwd));
        assert!(looks_like_untrusted_proxy(&none, ip("::1"), &fwd));
        assert!(looks_like_untrusted_proxy(&none, ip("fd00::5"), &fwd));
        // No forwarding headers, a public peer (could be any client), or a trusted
        // proxy: nothing to report.
        assert!(!looks_like_untrusted_proxy(
            &none,
            ip("172.18.0.1"),
            &HeaderMap::new()
        ));
        assert!(!looks_like_untrusted_proxy(&none, ip("198.51.100.1"), &fwd));
        let t = TrustedProxies::parse("172.16.0.0/12").unwrap();
        assert!(!looks_like_untrusted_proxy(&t, ip("172.18.0.1"), &fwd));
        assert!(looks_like_untrusted_proxy(&t, ip("10.0.0.2"), &fwd));
    }

    #[test]
    fn throttle_keys_group_ipv6_by_64() {
        assert_eq!(
            wide_throttle_key(ip("2001:db8:1:2:3:4:5:6")).as_deref(),
            Some("2001:db8:1::/48")
        );
        assert_eq!(wide_throttle_key(ip("192.0.2.1")), None);
        assert_eq!(throttle_key(ip("192.0.2.1")), "192.0.2.1");
        assert_eq!(
            throttle_key(ip("2001:db8:1:2:3:4:5:6")),
            "2001:db8:1:2::/64"
        );
        assert_eq!(throttle_key(ip("::ffff:192.0.2.1")), "192.0.2.1");
    }
}
