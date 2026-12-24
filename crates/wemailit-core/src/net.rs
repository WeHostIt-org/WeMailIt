//! Outbound connections: the [`ConnectPolicy`] (which mail servers the engine may
//! connect to) and the dialer that enforces it, plus the limits on concurrent
//! mail-server connections.
//!
//! Every IMAP and SMTP connection the engine opens (adding an account, sync, body
//! download, sending, saving to Sent) goes through the internal dialer:
//!
//! 1. The port is checked against the policy, before any DNS lookup.
//! 2. The host name is resolved once.
//! 3. **Every** resolved address is vetted; if any one is refused, the connection is
//!    refused (a host with mixed public and private addresses is refused as a
//!    whole).
//! 4. The engine connects to a vetted address itself, never to the name again, so
//!    a second DNS answer (DNS rebinding) cannot swap the target. The host name is
//!    still used for TLS (SNI and certificate verification).
//!
//! The `server` preset refuses loopback, private, link-local, shared (CGNAT),
//! multicast, broadcast, unspecified, documentation and other reserved addresses,
//! cloud metadata addresses, and IPv6 forms that embed such an IPv4 address
//! (IPv4-mapped, IPv4-compatible, NAT64 `64:ff9b::/96`, 6to4 `2002::/16`; the
//! local-use NAT64 prefix `64:ff9b:1::/48` is private, unless the IPv4 address
//! it embeds in any RFC 6052 layout is in a stricter class: cloud metadata,
//! loopback, link-local, shared, multicast, broadcast or reserved); it only
//! allows the standard mail ports. An administrator allow-list of host names,
//! addresses and networks, and of extra ports, overrides the address rules.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{timeout, Instant};

use crate::error::{Error, Result};
use crate::owner::OwnerId;

/// The ports the `server` preset allows: IMAPS 993, IMAP 143, SMTPS 465 and
/// submission 587.
pub const STANDARD_MAIL_PORTS: [u16; 4] = [993, 143, 465, 587];

/// Most resolved addresses tried per connection.
const MAX_ADDRESSES: usize = 8;

/// Well-known cloud metadata service addresses. Refused by the `server` preset even
/// when a network entry of the allow-list covers them; only an entry for exactly
/// that address allows one.
const METADATA_V4: [Ipv4Addr; 6] = [
    Ipv4Addr::new(169, 254, 169, 254), // AWS, Azure, GCP, OpenStack, DigitalOcean …
    Ipv4Addr::new(169, 254, 170, 2),   // AWS ECS task metadata
    Ipv4Addr::new(169, 254, 169, 253), // AWS DNS
    Ipv4Addr::new(100, 100, 100, 200), // Alibaba Cloud
    Ipv4Addr::new(192, 0, 0, 192),     // Oracle Cloud
    Ipv4Addr::new(168, 63, 129, 16),   // Azure WireServer (a public address)
];
/// Cloud platform service networks in public ranges, treated like the
/// metadata addresses: IBM Cloud's service endpoints.
const METADATA_V4_NETS: [([u8; 4], u32); 2] = [
    ([161, 26, 0, 0], 16), // IBM Cloud service network
    ([166, 8, 0, 0], 14),  // IBM Cloud private service endpoints
];

/// Whether `ip` is a cloud metadata address or in a platform service network.
fn is_metadata_v4(ip: Ipv4Addr) -> bool {
    METADATA_V4.contains(&ip)
        || METADATA_V4_NETS
            .iter()
            .any(|(net, prefix)| in_v4(ip, *net, *prefix))
}
const METADATA_V6: [Ipv6Addr; 1] = [
    Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254), // AWS IMDS over IPv6
];

/// What kind of address a resolved IP is. Everything but `Public` is refused by
/// the `server` preset unless allowed explicitly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AddressClass {
    Public,
    Loopback,
    Private,
    LinkLocal,
    /// 100.64.0.0/10, carrier-grade NAT.
    Shared,
    Multicast,
    Broadcast,
    Unspecified,
    /// Documentation, benchmarking, IETF and other non-routable ranges.
    Reserved,
    /// A cloud metadata service.
    Metadata,
}

impl AddressClass {
    fn describe(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Loopback => "loopback",
            Self::Private => "private",
            Self::LinkLocal => "link-local",
            Self::Shared => "shared (CGNAT)",
            Self::Multicast => "multicast",
            Self::Broadcast => "broadcast",
            Self::Unspecified => "unspecified",
            Self::Reserved => "reserved",
            Self::Metadata => "cloud metadata",
        }
    }

    /// Never a mail server, whatever the allow-list says.
    fn never_allowed(self) -> bool {
        matches!(self, Self::Multicast | Self::Broadcast | Self::Unspecified)
    }
}

fn in_v4(ip: Ipv4Addr, net: [u8; 4], prefix: u32) -> bool {
    let mask = u32::MAX.checked_shl(32 - prefix).unwrap_or(0);
    u32::from(ip) & mask == u32::from(Ipv4Addr::from(net)) & mask
}

fn in_v6(ip: Ipv6Addr, net: Ipv6Addr, prefix: u32) -> bool {
    let mask = u128::MAX.checked_shl(128 - prefix).unwrap_or(0);
    u128::from(ip) & mask == u128::from(net) & mask
}

pub(crate) fn classify_v4(ip: Ipv4Addr) -> AddressClass {
    use AddressClass::{
        Broadcast, Loopback, Metadata, Multicast, Private, Public, Reserved, Shared, Unspecified,
    };
    if is_metadata_v4(ip) {
        return Metadata;
    }
    if ip.is_unspecified() {
        return Unspecified;
    }
    if ip.is_broadcast() {
        return Broadcast;
    }
    let ranges: [([u8; 4], u32, AddressClass); 16] = [
        ([0, 0, 0, 0], 8, Reserved), // "this network"
        ([10, 0, 0, 0], 8, Private),
        ([100, 64, 0, 0], 10, Shared),
        ([127, 0, 0, 0], 8, Loopback),
        ([169, 254, 0, 0], 16, AddressClass::LinkLocal),
        ([172, 16, 0, 0], 12, Private),
        ([192, 0, 0, 0], 24, Reserved),   // IETF protocol assignments
        ([192, 0, 2, 0], 24, Reserved),   // documentation
        ([192, 88, 99, 0], 24, Reserved), // 6to4 relay anycast
        ([192, 168, 0, 0], 16, Private),
        ([198, 18, 0, 0], 15, Reserved),   // benchmarking
        ([198, 51, 100, 0], 24, Reserved), // documentation
        ([203, 0, 113, 0], 24, Reserved),  // documentation
        ([224, 0, 0, 0], 4, Multicast),
        ([240, 0, 0, 0], 4, Reserved),
        ([255, 255, 255, 255], 32, Broadcast),
    ];
    ranges
        .iter()
        .find(|(net, prefix, _)| in_v4(ip, *net, *prefix))
        .map_or(Public, |(_, _, class)| *class)
}

/// The IPv4 address an IPv6 address stands for or embeds, for the forms that reach
/// (or are translated to) that IPv4 host: IPv4-mapped, IPv4-compatible, NAT64
/// well-known prefix and 6to4.
fn embedded_v4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return Some(v4);
    }
    let s = ip.segments();
    let low = Ipv4Addr::new(
        (s[6] >> 8) as u8,
        (s[6] & 0xff) as u8,
        (s[7] >> 8) as u8,
        (s[7] & 0xff) as u8,
    );
    // IPv4-compatible (deprecated): ::a.b.c.d, but not :: and ::1.
    if s[..6] == [0; 6] && u32::from(low) > 1 {
        return Some(low);
    }
    // NAT64 well-known prefix 64:ff9b::/96.
    if in_v6(ip, Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, 0, 0), 96) {
        return Some(low);
    }
    // 6to4: 2002:aabb:ccdd::/48 embeds aa.bb.cc.dd.
    if s[0] == 0x2002 {
        return Some(Ipv4Addr::new(
            (s[1] >> 8) as u8,
            (s[1] & 0xff) as u8,
            (s[2] >> 8) as u8,
            (s[2] & 0xff) as u8,
        ));
    }
    None
}

/// The class of an address in the local-use NAT64 prefix `64:ff9b:1::/48`
/// (RFC 8215), `None` outside it.
///
/// The operator picks the length of the translation prefix inside it, so the
/// IPv4 address of every RFC 6052 layout a /48 can carry is classified: /48,
/// /56, /64 and /96 (octet 8, the `u` octet, is never part of the address).
/// The most restrictive class wins, so an address that may stand for a cloud
/// metadata, loopback, link-local, shared, multicast or reserved IPv4 host is
/// that, never "private". A layout whose IPv4 address is in `0.0.0.0/8` is
/// left out: no translator forwards to "this network", and the short forms
/// of small addresses (`64:ff9b:1::a00:1` under /48) would otherwise all read
/// as unspecified. Anything else in the prefix is private.
fn local_nat64_class(ip: Ipv6Addr) -> Option<AddressClass> {
    use AddressClass::{
        Broadcast, LinkLocal, Loopback, Metadata, Multicast, Private, Public, Reserved, Shared,
        Unspecified,
    };
    if !in_v6(ip, Ipv6Addr::new(0x64, 0xff9b, 1, 0, 0, 0, 0, 0), 48) {
        return None;
    }
    let o = ip.octets();
    let classes: Vec<AddressClass> = [
        [o[6], o[7], o[9], o[10]],    // /48
        [o[7], o[9], o[10], o[11]],   // /56
        [o[9], o[10], o[11], o[12]],  // /64
        [o[12], o[13], o[14], o[15]], // /96
    ]
    .into_iter()
    .filter(|v4| v4[0] != 0)
    .map(|v4| classify_v4(Ipv4Addr::from(v4)))
    .collect();
    // Most restrictive first.
    let order = [
        Metadata,
        Unspecified,
        Broadcast,
        Multicast,
        Loopback,
        LinkLocal,
        Shared,
        Reserved,
    ];
    let strictest = order.into_iter().find(|c| classes.contains(c));
    debug_assert!(classes
        .iter()
        .all(|c| order.contains(c) || matches!(c, Public | Private)));
    Some(strictest.unwrap_or(Private))
}

pub(crate) fn classify_v6(ip: Ipv6Addr) -> AddressClass {
    use AddressClass::{LinkLocal, Loopback, Metadata, Multicast, Private, Public, Reserved};
    if METADATA_V6.contains(&ip) {
        return Metadata;
    }
    if let Some(class) = local_nat64_class(ip) {
        return class;
    }
    if ip.is_unspecified() {
        return AddressClass::Unspecified;
    }
    if ip.is_loopback() {
        return Loopback;
    }
    if let Some(v4) = embedded_v4(ip) {
        return classify_v4(v4);
    }
    let ranges: [(Ipv6Addr, u32, AddressClass); 9] = [
        (Ipv6Addr::new(0xff00, 0, 0, 0, 0, 0, 0, 0), 8, Multicast),
        (Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0), 10, LinkLocal),
        (Ipv6Addr::new(0xfec0, 0, 0, 0, 0, 0, 0, 0), 10, Private), // site-local
        (Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0), 7, Private),  // unique local
        (Ipv6Addr::new(0x100, 0, 0, 0, 0, 0, 0, 0), 64, Reserved), // discard
        (Ipv6Addr::new(0x2001, 0, 0, 0, 0, 0, 0, 0), 23, Reserved), // IETF, Teredo, ORCHID
        (Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0), 32, Reserved), // documentation
        (Ipv6Addr::new(0x3fff, 0, 0, 0, 0, 0, 0, 0), 20, Reserved), // documentation
        (Ipv6Addr::new(0x5f00, 0, 0, 0, 0, 0, 0, 0), 16, Reserved), // SRv6 SIDs
    ];
    if let Some((_, _, class)) = ranges
        .iter()
        .find(|(net, prefix, _)| in_v6(ip, *net, *prefix))
    {
        return *class;
    }
    // Only 2000::/3 is allocated as global unicast.
    if in_v6(ip, Ipv6Addr::new(0x2000, 0, 0, 0, 0, 0, 0, 0), 3) {
        Public
    } else {
        Reserved
    }
}

/// Whether `ip` is a well-known cloud metadata service address (also in an IPv6
/// form that embeds one). Such an address is never a mail server or an identity
/// provider; the server refuses it in its settings and the `server` preset
/// refuses it for every configured endpoint.
pub fn is_cloud_metadata(ip: IpAddr) -> bool {
    classify(ip) == AddressClass::Metadata
}

pub(crate) fn classify(ip: IpAddr) -> AddressClass {
    match ip {
        IpAddr::V4(v4) => classify_v4(v4),
        IpAddr::V6(v6) => classify_v6(v6),
    }
}

/// An address or network in the allow-list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Network {
    addr: IpAddr,
    prefix: u8,
}

impl Network {
    fn parse(entry: &str) -> Option<Self> {
        let (addr, prefix) = match entry.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (entry, None),
        };
        let addr = match (addr.strip_prefix('['), addr.strip_suffix(']')) {
            (Some(_), Some(_)) => addr.get(1..addr.len() - 1)?,
            (None, None) => addr,
            _ => return None,
        };
        let addr: IpAddr = addr.parse().ok()?;
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
                p.parse::<u8>().ok().filter(|&p| p <= max)?
            }
            Some(_) => return None,
            None => max,
        };
        Some(Self { addr, prefix })
    }

    fn is_single(&self) -> bool {
        self.prefix == if self.addr.is_ipv4() { 32 } else { 128 }
    }

    fn contains(&self, ip: IpAddr) -> bool {
        // An IPv4-mapped IPv6 address is the IPv4 host itself.
        let ip = match ip {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
            v4 @ IpAddr::V4(_) => v4,
        };
        match (self.addr, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => in_v4(ip, net.octets(), u32::from(self.prefix)),
            (IpAddr::V6(net), IpAddr::V6(ip)) => in_v6(ip, net, u32::from(self.prefix)),
            _ => false,
        }
    }
}

impl fmt::Display for Network {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.addr, self.prefix)
    }
}

/// Addresses and networks an operator refuses for Load Images picture fetches
/// ([`crate::remote_images`]), on top of the built-in refusals (everything
/// that is not a public unicast address, and the cloud metadata addresses).
/// It can only add refusals: nothing in it allows an address. The server
/// reads it from `WEMAILIT_IMAGES_DENY`; the desktop app has none.
///
/// Typical entries are the server's own public addresses, and any public
/// address of the operator's network that should never be fetched from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PictureDenyList(Vec<Network>);

impl PictureDenyList {
    /// Most entries.
    pub const MAX_ENTRIES: usize = 1000;

    /// Parses a comma-separated list of IPv4 and IPv6 addresses and CIDR
    /// networks (`203.0.113.7, 198.51.100.0/24, 2001:db8::/32`). Blanks
    /// around entries and empty entries are ignored; an empty list refuses
    /// nothing more.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] naming the first entry that is not an address
    /// or network, or when there are more than [`Self::MAX_ENTRIES`].
    pub fn parse(list: &str) -> Result<Self> {
        let mut networks = Vec::new();
        for entry in list.split(',').map(str::trim).filter(|e| !e.is_empty()) {
            let network = Network::parse(entry).ok_or_else(|| {
                Error::invalid_config(
                    "images deny list",
                    format!("{entry:?} is not an IP address or CIDR network"),
                )
            })?;
            networks.push(network);
        }
        if networks.len() > Self::MAX_ENTRIES {
            return Err(Error::invalid_config(
                "images deny list",
                format!("at most {} entries", Self::MAX_ENTRIES),
            ));
        }
        Ok(Self(networks))
    }

    /// Whether nothing is listed.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether `ip` is listed, also in an IPv6 form that stands for or embeds
    /// a listed IPv4 address (IPv4-mapped, IPv4-compatible, NAT64, 6to4).
    pub fn contains(&self, ip: IpAddr) -> bool {
        let embedded = match ip {
            IpAddr::V6(v6) => embedded_v4(v6).map(IpAddr::V4),
            IpAddr::V4(_) => None,
        };
        self.0
            .iter()
            .any(|n| n.contains(ip) || embedded.is_some_and(|v4| n.contains(v4)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Desktop,
    Server,
}

/// Which mail servers the engine may connect to. Applied inside the engine to every
/// IMAP and SMTP connection.
///
/// - [`ConnectPolicy::desktop`]: a person on their own computer may use any server,
///   including one on their own network or machine, on any port. Only addresses
///   that can never be a mail server (unspecified, multicast, broadcast) are
///   refused.
/// - [`ConnectPolicy::server`] (the default): for an engine shared by many users,
///   who choose hosts and ports themselves. Only public unicast addresses and the
///   [`STANDARD_MAIL_PORTS`] are allowed. An administrator can allow more with
///   [`ConnectPolicy::allow_host`] and [`ConnectPolicy::allow_port`], for example a
///   Mailcow server on the private network next to WeMailIt.
///
/// Both presets can also require named hosts to resolve to public addresses
/// only ([`ConnectPolicy::require_public`]): mail servers a person took from a
/// lookup without saying they are on a private network.
///
/// Changing the policy affects new connections only.
#[derive(Clone, PartialEq, Eq)]
pub struct ConnectPolicy {
    mode: Mode,
    extra_ports: BTreeSet<u16>,
    allowed_hosts: BTreeSet<String>,
    allowed_networks: Vec<Network>,
    endpoints: BTreeSet<AllowedEndpoint>,
    /// Host names that must resolve to public addresses only, whatever else
    /// allows ([`ConnectPolicy::require_public`]).
    public_only: BTreeSet<String>,
}

/// One entry of [`ConnectPolicy::allow_endpoint`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct AllowedEndpoint {
    /// Normalised host name, or an IP address in its canonical text form.
    host: String,
    port: u16,
    /// Whether a host name may resolve to private addresses.
    private_network: bool,
}

/// `host` normalised for comparing with [`AllowedEndpoint::host`]: an IP address
/// (also in brackets) in canonical form, else a lower-case name without a
/// trailing dot.
fn endpoint_host(host: &str) -> String {
    let trimmed = host.trim();
    let bare = trimmed
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(trimmed);
    bare.parse::<IpAddr>()
        .map_or_else(|_| normalize_host(bare), |ip| ip.to_string())
}

impl fmt::Debug for ConnectPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectPolicy")
            .field("mode", &self.mode)
            .field("extra_ports", &self.extra_ports)
            .field("allowed_hosts", &self.allowed_hosts)
            .field("endpoints", &self.endpoints)
            .field("public_only", &self.public_only)
            .field(
                "allowed_networks",
                &self
                    .allowed_networks
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl Default for ConnectPolicy {
    /// The `server` preset: deny by default.
    fn default() -> Self {
        Self::server()
    }
}

/// Lower-case, without a trailing dot.
fn normalize_host(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

impl ConnectPolicy {
    /// The permissive preset for the single-user desktop app.
    pub fn desktop() -> Self {
        Self {
            mode: Mode::Desktop,
            extra_ports: BTreeSet::new(),
            allowed_hosts: BTreeSet::new(),
            allowed_networks: Vec::new(),
            endpoints: BTreeSet::new(),
            public_only: BTreeSet::new(),
        }
    }

    /// Requires `host` to resolve to public addresses only, on either preset
    /// and whatever else allows it: every address is checked at each
    /// connection (all or nothing) and only checked addresses are connected
    /// to. For mail servers taken from a lookup of published settings without
    /// the person saying they are on a private network, so a name that answers
    /// with a private address later (DNS rebinding) is never connected to.
    /// An IP address or an empty name adds nothing.
    #[must_use]
    pub fn require_public(mut self, host: &str) -> Self {
        let host = endpoint_host(host);
        if !host.is_empty() && host.parse::<IpAddr>().is_err() {
            self.public_only.insert(host);
        }
        self
    }

    /// Takes back [`ConnectPolicy::require_public`] for `host`.
    #[must_use]
    pub fn without_required_public(mut self, host: &str) -> Self {
        self.public_only.remove(&endpoint_host(host));
        self
    }

    /// Whether [`ConnectPolicy::require_public`] holds for `host`.
    pub fn requires_public(&self, host: &str) -> bool {
        self.public_only.contains(&endpoint_host(host))
    }

    /// The restrictive preset for a server shared by many users. See
    /// [`ConnectPolicy`].
    pub fn server() -> Self {
        Self {
            mode: Mode::Server,
            ..Self::desktop()
        }
    }

    /// Whether this is the restrictive `server` preset (with or without additions).
    pub fn is_server(&self) -> bool {
        self.mode == Mode::Server
    }

    /// Allows connections to `entry` whatever its addresses are (`server` preset;
    /// the `desktop` preset allows everything anyway):
    ///
    /// - a host name (`mail.internal.example`): every address it resolves to is
    ///   allowed, except cloud metadata addresses;
    /// - an IP address (`10.0.0.5`, `fd12::5`): that address, also a cloud metadata
    ///   address if it is exactly one;
    /// - a network (`10.0.0.0/24`): addresses in it, except cloud metadata
    ///   addresses.
    ///
    /// Unspecified, multicast and broadcast addresses are never allowed. Ports are
    /// checked separately ([`ConnectPolicy::allow_port`]).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] for an empty or malformed entry.
    pub fn allow_host(mut self, entry: &str) -> Result<Self> {
        let entry = entry.trim();
        let invalid = || {
            Error::invalid_config(
                "connect_policy.allow_hosts",
                "not a host name, address or network",
            )
        };
        if entry.is_empty() {
            return Err(invalid());
        }
        if entry.contains('/') || entry.parse::<IpAddr>().is_ok() || entry.starts_with('[') {
            let network = Network::parse(entry).ok_or_else(invalid)?;
            self.allowed_networks.push(network);
            return Ok(self);
        }
        let host = normalize_host(entry);
        if host.is_empty()
            || host.len() > 253
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return Err(invalid());
        }
        self.allowed_hosts.insert(host);
        Ok(self)
    }

    /// Allows `port` in addition to the [`STANDARD_MAIL_PORTS`] (`server` preset).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] for port 0.
    pub fn allow_port(mut self, port: u16) -> Result<Self> {
        if port == 0 {
            return Err(Error::invalid_config(
                "connect_policy.allow_ports",
                "must not be 0",
            ));
        }
        self.extra_ports.insert(port);
        Ok(self)
    }

    /// Allows exactly `host` on `port` (`server` preset): the narrow allow-list
    /// for a mail server an administrator configured, which opens nothing for any
    /// other host or port.
    ///
    /// - The port is allowed for this host only.
    /// - An IP address (`10.0.0.5`, `[fd12::5]`) allows exactly that address.
    /// - A host name is vetted like any other unless `private_network` is set: it
    ///   must resolve to public addresses only, so a public name that suddenly
    ///   resolves to a private address is refused. With `private_network` (the
    ///   administrator stated that the server is on a private network), it may
    ///   also resolve to private, loopback, link-local and other non-public
    ///   addresses, never to cloud metadata, unspecified, multicast or broadcast
    ///   ones.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] for port 0 or a malformed host.
    pub fn allow_endpoint(mut self, host: &str, port: u16, private_network: bool) -> Result<Self> {
        if port == 0 {
            return Err(Error::invalid_config(
                "connect_policy.endpoints",
                "port must not be 0",
            ));
        }
        let host = endpoint_host(host);
        if host.is_empty()
            || host.len() > 253
            || (host.parse::<IpAddr>().is_err()
                && !host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')))
        {
            return Err(Error::invalid_config(
                "connect_policy.endpoints",
                "not a host name or address",
            ));
        }
        self.endpoints.insert(AllowedEndpoint {
            host,
            port,
            private_network,
        });
        Ok(self)
    }

    /// The [`ConnectPolicy::allow_endpoint`] entries for `host` on `port`.
    fn endpoint_entries(&self, host: &str, port: u16) -> impl Iterator<Item = &AllowedEndpoint> {
        let host = endpoint_host(host);
        self.endpoints
            .iter()
            .filter(move |e| e.port == port && e.host == host)
    }

    /// Checks the port for `host`: allowed by [`ConnectPolicy::check_port`] or by an
    /// endpoint entry for exactly this host and port.
    pub(crate) fn check_endpoint_port(&self, host: &str, port: u16) -> Result<()> {
        if port != 0 && self.endpoint_entries(host, port).next().is_some() {
            return Ok(());
        }
        self.check_port(port)
    }

    /// Checks one resolved address of `host` connected to on `port`: allowed by
    /// [`ConnectPolicy::check_address`] or by an endpoint entry for exactly this
    /// host and port.
    pub(crate) fn check_endpoint_address(&self, host: &str, port: u16, ip: IpAddr) -> Result<()> {
        let class = classify(ip);
        // A host that must be public: nothing else can allow another address.
        if class != AddressClass::Public && self.requires_public(host) {
            return Err(Error::PolicyDenied(format!(
                "{host} resolves to {ip}, a {} address, and was not confirmed as a server on a \
                 private network",
                class.describe()
            )));
        }
        // An endpoint entry never allows a cloud metadata address, whether the
        // administrator named it as an address or as a host name that resolves to
        // it: a mail server or identity provider is never the metadata service.
        if self.mode == Mode::Server && class == AddressClass::Metadata {
            return Err(Error::PolicyDenied(format!(
                "{host} resolves to {ip}, a cloud metadata address"
            )));
        }
        if self.mode == Mode::Server && !class.never_allowed() {
            let literal = host
                .trim()
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<IpAddr>()
                .ok();
            let allowed = self.endpoint_entries(host, port).any(|e| match literal {
                // The administrator named exactly this address.
                Some(named) => named == ip,
                None => {
                    e.private_network
                        && class != AddressClass::Metadata
                        && class != AddressClass::Public
                }
            });
            if allowed {
                return Ok(());
            }
        }
        self.check_address(host, ip)
    }

    /// Checks a ManageSieve connection (the Filters page) before resolving:
    /// `port` must be exactly `sieve_port` (4190, [`crate::managesieve::DEFAULT_PORT`])
    /// and `host` exactly the account's own IMAP host `mail_host`, whose own
    /// endpoint (`mail_host` on `mail_port`) must still be allowed.
    ///
    /// The ManageSieve port is not one of the [`STANDARD_MAIL_PORTS`]: no other
    /// connection may use it, and a ManageSieve connection may not go anywhere
    /// else. The addresses are then vetted exactly as for the IMAP endpoint
    /// ([`ConnectPolicy::check_endpoint_address`] with `mail_port`), so an
    /// administrator's endpoint entry for the IMAP server covers its filter
    /// service and nothing else.
    ///
    /// With `custom` (the account names its own filter server in Server
    /// Settings, [`crate::config::AccountConfig::filters`]) the host and port
    /// are instead checked exactly as a mail server endpoint the person
    /// entered: [`ConnectPolicy::check_endpoint_port`] here, and every address
    /// with [`ConnectPolicy::check_endpoint_address`] on that port. On the
    /// `server` preset that means only the standard mail ports and what the
    /// administrator allowed (an allowed host, network or port, or an endpoint
    /// entry for exactly this host and port); 4190 is never added to the
    /// standard ports.
    pub(crate) fn check_managesieve(
        &self,
        host: &str,
        port: u16,
        mail_host: &str,
        mail_port: u16,
        sieve_port: u16,
        custom: bool,
    ) -> Result<()> {
        if custom {
            if endpoint_host(host).is_empty() {
                return Err(Error::PolicyDenied("no filter server host".into()));
            }
            return self.check_endpoint_port(host, port);
        }
        if port == 0 || port != sieve_port {
            return Err(Error::PolicyDenied(format!(
                "port {port} is not the ManageSieve port"
            )));
        }
        let host = endpoint_host(host);
        if host.is_empty() || host != endpoint_host(mail_host) {
            return Err(Error::PolicyDenied(
                "ManageSieve connects only to the account's own mail host".into(),
            ));
        }
        self.check_endpoint_port(mail_host, mail_port)
    }

    /// Checks a DAV connection (calendars and contacts, [`crate::dav`])
    /// before resolving: `port` must be exactly [`crate::dav::DAV_PORT`]
    /// (443) and `host` exactly the account's own IMAP host `mail_host`,
    /// whose own endpoint (`mail_host` on `mail_port`) must still be
    /// allowed. The DAV port is this rule's own constant, never the
    /// caller's; only a test build's dialer may name another one
    /// ([`Dialer::check_dav`]).
    ///
    /// This is where DAV's port is decided. 443 is not one of the
    /// [`STANDARD_MAIL_PORTS`] and is never added to them: it is allowed
    /// here for the account's mail host only, and a DAV connection may go
    /// nowhere else. The addresses are then vetted exactly as for the IMAP
    /// endpoint ([`ConnectPolicy::check_endpoint_address`] with
    /// `mail_port`), so an administrator's rules for the mail server (an
    /// allowed host, network, or endpoint entry) cover its DAV service and
    /// nothing else.
    pub(crate) fn check_dav(
        &self,
        host: &str,
        port: u16,
        mail_host: &str,
        mail_port: u16,
    ) -> Result<()> {
        self.dav_rule(host, port, mail_host, mail_port, crate::dav::DAV_PORT)
    }

    /// [`ConnectPolicy::check_dav`] with the DAV port `dav_port`: 443, or a
    /// test listener's port held by a test build's dialer.
    fn dav_rule(
        &self,
        host: &str,
        port: u16,
        mail_host: &str,
        mail_port: u16,
        dav_port: u16,
    ) -> Result<()> {
        if port == 0 || port != dav_port {
            return Err(Error::PolicyDenied(format!(
                "port {port} is not the DAV port"
            )));
        }
        let host = endpoint_host(host);
        if host.is_empty() || host != endpoint_host(mail_host) {
            return Err(Error::PolicyDenied(
                "DAV connects only to the account's own mail host".into(),
            ));
        }
        self.check_endpoint_port(mail_host, mail_port)
    }

    /// Checks the port. Done before resolving, so a refused port costs no lookup.
    pub(crate) fn check_port(&self, port: u16) -> Result<()> {
        if port == 0 {
            return Err(Error::PolicyDenied("port 0".into()));
        }
        if self.mode == Mode::Desktop
            || STANDARD_MAIL_PORTS.contains(&port)
            || self.extra_ports.contains(&port)
        {
            return Ok(());
        }
        Err(Error::PolicyDenied(format!(
            "port {port} is not a standard mail port and not allowed by the administrator"
        )))
    }

    /// Checks a connection to `ip`, one resolved address of `host`, on `port`:
    /// the port, then the address, exactly as the engine's own dialer does before
    /// it connects (endpoint entries first, then the general rules).
    ///
    /// For hosts that open their own connections under this policy (the server's
    /// single sign-on client). They must resolve the name once, call this for
    /// **every** address (refusing the host if any one is refused), connect to a
    /// vetted address and never to the name again.
    ///
    /// # Errors
    ///
    /// [`Error::PolicyDenied`] when the port or the address is not allowed.
    pub fn check_connect(&self, host: &str, port: u16, ip: IpAddr) -> Result<()> {
        self.check_endpoint_port(host, port)?;
        self.check_endpoint_address(host, port, ip)
    }

    /// Checks one resolved address of `host`.
    pub(crate) fn check_address(&self, host: &str, ip: IpAddr) -> Result<()> {
        let class = classify(ip);
        let denied = |why: &str| {
            Err(Error::PolicyDenied(format!(
                "{host} resolves to {ip}, a {} address{why}",
                class.describe()
            )))
        };
        if class.never_allowed() {
            return denied("");
        }
        if self.mode == Mode::Desktop || class == AddressClass::Public {
            return Ok(());
        }
        let exact = self
            .allowed_networks
            .iter()
            .any(|n| n.is_single() && n.contains(ip));
        if class == AddressClass::Metadata {
            return if exact {
                Ok(())
            } else {
                denied(" (only an allow-list entry for exactly this address allows it)")
            };
        }
        if exact
            || self.allowed_hosts.contains(&normalize_host(host))
            || self.allowed_networks.iter().any(|n| n.contains(ip))
        {
            return Ok(());
        }
        denied("")
    }
}

/// How host names are resolved.
#[derive(Clone, Default)]
pub(crate) enum Resolver {
    /// The operating system's resolver.
    #[default]
    System,
    /// Exactly one name, answered with addresses looked up and vetted earlier
    /// (Detect Settings, [`crate::detect`]): every connection of one detection
    /// goes to these addresses, so no later DNS answer can change the target.
    /// Any other name fails; IP literals work.
    Pinned {
        /// The name, normalised (lower case, no trailing dot).
        host: String,
        /// Its vetted addresses.
        addrs: Arc<[IpAddr]>,
    },
    /// Fixed answers (tests only). Names not in the map fail; IP literals work.
    #[cfg(test)]
    Fixed(Arc<FixedDns>),
    /// A fixed table of names (other crates' tests, through
    /// `TestHooks::with_feed_names`; absent from release builds). Names not
    /// in it fail; IP literals work.
    #[cfg(feature = "test-support")]
    Table(Arc<HashMap<String, Vec<IpAddr>>>),
}

/// Answers of the test resolver, changeable while in use (to simulate DNS
/// rebinding), and a count of lookups.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct FixedDns {
    map: Mutex<HashMap<String, Vec<IpAddr>>>,
    lookups: std::sync::atomic::AtomicUsize,
    /// How long each lookup of a name takes (a slow resolver).
    delay: Mutex<Option<Duration>>,
}

#[cfg(test)]
impl FixedDns {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Sets the answer for `host`.
    pub fn set(&self, host: &str, ips: &[IpAddr]) {
        if let Ok(mut map) = self.map.lock() {
            map.insert(normalize_host(host), ips.to_vec());
        }
    }

    /// Makes every lookup of a name take `delay` from now on.
    pub fn set_delay(&self, delay: Duration) {
        if let Ok(mut d) = self.delay.lock() {
            *d = Some(delay);
        }
    }

    fn delay(&self) -> Option<Duration> {
        self.delay.lock().ok().and_then(|d| *d)
    }

    /// Lookups of names (not IP literals) so far.
    pub fn lookups(&self) -> usize {
        self.lookups.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn lookup(&self, host: &str) -> Option<Vec<IpAddr>> {
        self.lookups
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.map.lock().ok()?.get(&normalize_host(host)).cloned()
    }
}

impl fmt::Debug for Resolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::System => f.write_str("System"),
            Self::Pinned { .. } => f.write_str("Pinned"),
            #[cfg(test)]
            Self::Fixed(_) => f.write_str("Fixed"),
            #[cfg(feature = "test-support")]
            Self::Table(_) => f.write_str("Table"),
        }
    }
}

impl Resolver {
    pub(crate) async fn resolve(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>> {
        if let Ok(ip) = host.parse::<IpAddr>() {
            return Ok(vec![SocketAddr::new(ip, port)]);
        }
        match self {
            Self::System => Ok(tokio::net::lookup_host((host, port))
                .await
                .map_err(|e| Error::io(crate::error::RESOLVING, &e))?
                .collect()),
            Self::Pinned {
                host: pinned,
                addrs,
            } => {
                if normalize_host(host) == *pinned {
                    Ok(addrs.iter().map(|ip| SocketAddr::new(*ip, port)).collect())
                } else {
                    Err(Error::Io {
                        context: crate::error::RESOLVING,
                        message: "not the name being detected".into(),
                    })
                }
            }
            #[cfg(test)]
            Self::Fixed(dns) => {
                if let Some(delay) = dns.delay() {
                    tokio::time::sleep(delay).await;
                }
                dns.lookup(host)
                    .map(|ips| ips.iter().map(|ip| SocketAddr::new(*ip, port)).collect())
                    .ok_or_else(|| Error::Io {
                        context: crate::error::RESOLVING,
                        message: "unknown host".into(),
                    })
            }
            #[cfg(feature = "test-support")]
            Self::Table(table) => table
                .get(&normalize_host(host))
                .map(|ips| ips.iter().map(|ip| SocketAddr::new(*ip, port)).collect())
                .ok_or_else(|| Error::Io {
                    context: crate::error::RESOLVING,
                    message: "unknown host".into(),
                }),
        }
    }
}

/// Opens TCP connections to mail servers under a [`ConnectPolicy`].
///
/// Clones share the policy: [`Dialer::set_policy`] on one changes it for all of
/// them (the engine's IMAP and SMTP connectors hold clones of one dialer). Each
/// connection uses the policy that was current when it started.
#[derive(Debug, Clone)]
pub(crate) struct Dialer {
    policy: Arc<std::sync::RwLock<DialerPolicy>>,
    resolver: Resolver,
    /// The DAV rule's port instead of 443 (a test's listener;
    /// [`Dialer::with_dav_test_port`]).
    #[cfg(any(test, feature = "test-support"))]
    dav_test_port: Option<u16>,
    /// Where connections to Mailcow's own IMAP and SMTP ports (993 and 587)
    /// go after every check passed (a test's listeners;
    /// [`Dialer::with_mailcow_test_ports`]).
    #[cfg(any(test, feature = "test-support"))]
    mailcow_test_ports: Option<(u16, u16)>,
}

/// A dialer's policy: the one set, the public-only holds counted per host
/// ([`Dialer::hold_public`]), and the two combined, which every connection
/// uses. All three change together under one lock.
#[derive(Debug)]
struct DialerPolicy {
    /// The policy last set ([`Dialer::set_policy`]).
    set: ConnectPolicy,
    /// Normalised host name to the number of holds on it.
    holds: BTreeMap<String, usize>,
    /// `set` with [`ConnectPolicy::require_public`] for every held host.
    current: Arc<ConnectPolicy>,
}

impl DialerPolicy {
    fn new(policy: ConnectPolicy) -> Self {
        Self {
            current: Arc::new(policy.clone()),
            set: policy,
            holds: BTreeMap::new(),
        }
    }

    fn refresh(&mut self) {
        self.current = Arc::new(
            self.holds
                .keys()
                .fold(self.set.clone(), |p, h| p.require_public(h)),
        );
    }
}

/// The hosts [`Dialer::hold_public`] counts: normalised names, without IP
/// addresses, empty names or repeats.
fn public_hold_hosts(hosts: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for host in hosts {
        let host = endpoint_host(host);
        if !host.is_empty() && host.parse::<IpAddr>().is_err() && !out.contains(&host) {
            out.push(host);
        }
    }
    out
}

impl Default for Dialer {
    fn default() -> Self {
        Self::new(ConnectPolicy::default())
    }
}

impl Dialer {
    pub fn new(policy: ConnectPolicy) -> Self {
        Self {
            policy: Arc::new(std::sync::RwLock::new(DialerPolicy::new(policy))),
            resolver: Resolver::default(),
            #[cfg(any(test, feature = "test-support"))]
            dav_test_port: None,
            #[cfg(any(test, feature = "test-support"))]
            mailcow_test_ports: None,
        }
    }

    /// A dialer with its own resolver: Detect Settings' pinned answer
    /// ([`Resolver::Pinned`]), or a test's fixed answers.
    pub fn with_resolver(policy: ConnectPolicy, resolver: Resolver) -> Self {
        Self {
            policy: Arc::new(std::sync::RwLock::new(DialerPolicy::new(policy))),
            resolver,
            #[cfg(any(test, feature = "test-support"))]
            dav_test_port: None,
            #[cfg(any(test, feature = "test-support"))]
            mailcow_test_ports: None,
        }
    }

    /// The current policy, with every public-only hold
    /// ([`Dialer::hold_public`]). Changing it cannot panic, so a poisoned lock
    /// still holds a complete policy and is used as is.
    pub fn policy(&self) -> Arc<ConnectPolicy> {
        match self.policy.read() {
            Ok(p) => p.current.clone(),
            Err(poisoned) => poisoned.into_inner().current.clone(),
        }
    }

    fn update(&self, change: impl FnOnce(&mut DialerPolicy)) {
        let mut guard = match self.policy.write() {
            Ok(p) => p,
            Err(poisoned) => poisoned.into_inner(),
        };
        change(&mut guard);
        guard.refresh();
    }

    /// Replaces the policy for connections started from now on, in this dialer and
    /// all its clones. Public-only holds stay.
    pub fn set_policy(&self, policy: ConnectPolicy) {
        self.update(|p| p.set = policy);
    }

    /// Requires `hosts` to resolve to public addresses only
    /// ([`ConnectPolicy::require_public`]) until [`Dialer::release_public`]
    /// with the same hosts. Counted per host under the policy's lock: holds of
    /// two callers on one host never undo each other, and a host stays held
    /// until its last holder releases it.
    pub fn hold_public(&self, hosts: &[String]) {
        let hosts = public_hold_hosts(hosts);
        if hosts.is_empty() {
            return;
        }
        self.update(|p| {
            for host in hosts {
                *p.holds.entry(host).or_default() += 1;
            }
        });
    }

    /// Takes back one [`Dialer::hold_public`] of `hosts`.
    pub fn release_public(&self, hosts: &[String]) {
        let hosts = public_hold_hosts(hosts);
        if hosts.is_empty() {
            return;
        }
        self.update(|p| {
            for host in hosts {
                if let Some(count) = p.holds.get_mut(&host) {
                    *count -= 1;
                    if *count == 0 {
                        p.holds.remove(&host);
                    }
                }
            }
        });
    }

    /// Checks the port, resolves `host` and vets every address it resolves to,
    /// without connecting. Returns the vetted addresses.
    pub async fn vet(&self, host: &str, port: u16, limit: Duration) -> Result<Vec<SocketAddr>> {
        self.vet_until(host.trim(), port, Instant::now() + limit)
            .await
    }

    async fn vet_until(&self, host: &str, port: u16, deadline: Instant) -> Result<Vec<SocketAddr>> {
        // One policy for the whole connection, even if it is replaced meanwhile.
        let policy = self.policy();
        policy.check_endpoint_port(host, port)?;
        self.resolve_and_vet(&policy, host, port, port, deadline)
            .await
    }

    /// Resolves `host` and vets every address as one of `host` on
    /// `address_port` (the endpoint whose allow-list entries apply).
    async fn resolve_and_vet(
        &self,
        policy: &ConnectPolicy,
        host: &str,
        port: u16,
        address_port: u16,
        deadline: Instant,
    ) -> Result<Vec<SocketAddr>> {
        let mut addrs = tokio::time::timeout_at(deadline, self.resolver.resolve(host, port))
            .await
            .map_err(|_| Error::Timeout("resolving the server name"))??;
        let mut seen = BTreeSet::new();
        addrs.retain(|a| seen.insert(*a));
        if addrs.is_empty() {
            return Err(Error::Io {
                context: crate::error::RESOLVING,
                message: "no addresses".into(),
            });
        }
        // All or nothing: one refused address refuses the host.
        for addr in &addrs {
            policy.check_endpoint_address(host, address_port, addr.ip())?;
        }
        Ok(addrs)
    }

    /// Resolves `host`, vets every address, and connects to the first vetted
    /// address that answers, all within `limit`.
    pub async fn connect(&self, host: &str, port: u16, limit: Duration) -> Result<TcpStream> {
        let deadline = Instant::now() + limit;
        let addrs = self.vet_until(host.trim(), port, deadline).await?;
        #[cfg(any(test, feature = "test-support"))]
        let addrs = self.to_test_ports(addrs);
        connect_vetted(addrs, deadline).await
    }

    /// Vetted addresses on 993 or 587 with the test's ports instead, if set.
    #[cfg(any(test, feature = "test-support"))]
    fn to_test_ports(&self, mut addrs: Vec<SocketAddr>) -> Vec<SocketAddr> {
        if let Some((imap, smtp)) = self.mailcow_test_ports {
            for a in &mut addrs {
                match a.port() {
                    993 => a.set_port(imap),
                    587 => a.set_port(smtp),
                    _ => {}
                }
            }
        }
        addrs
    }

    /// Connections to 993 and 587 go to these ports of the same, vetted host
    /// (a test's fakes cannot listen on Mailcow's own ports).
    #[cfg(feature = "test-support")]
    pub(crate) fn with_mailcow_test_ports(mut self, imap: u16, smtp: u16) -> Self {
        self.mailcow_test_ports = Some((imap, smtp));
        self
    }

    /// Connects to the ManageSieve service of an account's mail server: only
    /// `host` equal to the account's IMAP host `mail_host`, only on
    /// `sieve_port` ([`ConnectPolicy::check_managesieve`]), addresses vetted as
    /// for the IMAP endpoint (`mail_host` on `mail_port`).
    ///
    /// With `custom`, `host` and `port` are the account's own filter server
    /// setting, checked and vetted as a mail server endpoint the person
    /// entered (see [`ConnectPolicy::check_managesieve`]).
    #[allow(clippy::too_many_arguments)]
    pub async fn connect_managesieve(
        &self,
        host: &str,
        port: u16,
        mail_host: &str,
        mail_port: u16,
        sieve_port: u16,
        custom: bool,
        limit: Duration,
    ) -> Result<TcpStream> {
        let deadline = Instant::now() + limit;
        let policy = self.policy();
        let host = host.trim();
        let mail_host = mail_host.trim();
        policy.check_managesieve(host, port, mail_host, mail_port, sieve_port, custom)?;
        let address_port = if custom { port } else { mail_port };
        let addrs = self
            .resolve_and_vet(&policy, host, port, address_port, deadline)
            .await?;
        connect_vetted(addrs, deadline).await
    }

    /// The DAV rule ([`ConnectPolicy::check_dav`]) under the current policy:
    /// `port` must be [`crate::dav::DAV_PORT`]. A test build's dialer may
    /// hold a test listener's port instead ([`Dialer::with_dav_test_port`]).
    pub(crate) fn check_dav(
        &self,
        host: &str,
        port: u16,
        mail_host: &str,
        mail_port: u16,
    ) -> Result<()> {
        self.check_dav_with(&self.policy(), host, port, mail_host, mail_port)
    }

    // `self` holds the test port only in test builds.
    #[cfg_attr(not(any(test, feature = "test-support")), allow(clippy::unused_self))]
    fn check_dav_with(
        &self,
        policy: &ConnectPolicy,
        host: &str,
        port: u16,
        mail_host: &str,
        mail_port: u16,
    ) -> Result<()> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(test_port) = self.dav_test_port {
            return policy.dav_rule(host, port, mail_host, mail_port, test_port);
        }
        policy.check_dav(host, port, mail_host, mail_port)
    }

    /// The DAV rule allows `port` instead of 443 for this dialer (tests and
    /// the `test-support` feature, refused in release builds: a local
    /// listener). Clones made from it keep the port; the engine's other
    /// dialers do not have it.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub(crate) fn with_dav_test_port(mut self, port: u16) -> Self {
        self.dav_test_port = Some(port);
        self
    }

    /// Connects to the DAV service (calendars and contacts) of an account's
    /// mail server: only `host` equal to the account's IMAP host
    /// `mail_host`, only on the DAV port ([`Dialer::check_dav`]), addresses
    /// vetted as for the IMAP endpoint (`mail_host` on `mail_port`),
    /// connected to a vetted address (no second lookup).
    pub async fn connect_dav(
        &self,
        host: &str,
        port: u16,
        mail_host: &str,
        mail_port: u16,
        limit: Duration,
    ) -> Result<TcpStream> {
        let deadline = Instant::now() + limit;
        let policy = self.policy();
        let host = host.trim();
        let mail_host = mail_host.trim();
        self.check_dav_with(&policy, host, port, mail_host, mail_port)?;
        let addrs = self
            .resolve_and_vet(&policy, host, port, mail_port, deadline)
            .await?;
        connect_vetted(addrs, deadline).await
    }
}

/// Connects to the first of the vetted `addrs` that answers before `deadline`.
async fn connect_vetted(addrs: Vec<SocketAddr>, deadline: Instant) -> Result<TcpStream> {
    let mut last = None;
    for addr in addrs.into_iter().take(MAX_ADDRESSES) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match timeout(remaining, TcpStream::connect(addr)).await {
            Err(_) => return Err(Error::Timeout("connecting to the server")),
            Ok(Ok(tcp)) => {
                // Connected to exactly the vetted address.
                if tcp.peer_addr().ok() != Some(addr) {
                    return Err(Error::PolicyDenied(
                        "connected peer differs from the vetted address".into(),
                    ));
                }
                tcp.set_nodelay(true)
                    .map_err(|e| Error::io("configuring the connection", &e))?;
                return Ok(tcp);
            }
            Ok(Err(e)) => last = Some(e),
        }
    }
    Err(last.map_or_else(
        || Error::Io {
            context: "connecting to the server",
            message: "no address answered".into(),
        },
        |e| Error::io("connecting to the server", &e),
    ))
}

// --------------------------------------------------------------- connection limits

/// Limits concurrent mail-server connections, engine-wide and per owner.
#[derive(Debug)]
pub(crate) struct ConnectionLimiter {
    global: Arc<Semaphore>,
    per_owner: usize,
    owners: Mutex<HashMap<OwnerId, Arc<Semaphore>>>,
    wait: Duration,
}

/// One mail-server connection's share of the limits; released when dropped.
#[derive(Debug)]
pub(crate) struct ConnectionPermit {
    global: Option<OwnedSemaphorePermit>,
    owner: Option<OwnedSemaphorePermit>,
    slot: Option<(Arc<ConnectionLimiter>, OwnerId)>,
}

impl Drop for ConnectionPermit {
    fn drop(&mut self) {
        self.global.take();
        self.owner.take();
        if let Some((limiter, owner)) = self.slot.take() {
            limiter.release_owner(&owner);
        }
    }
}

impl ConnectionLimiter {
    pub fn new(global: usize, per_owner: usize, wait: Duration) -> Self {
        Self {
            global: Arc::new(Semaphore::new(global)),
            per_owner,
            owners: Mutex::new(HashMap::new()),
            wait,
        }
    }

    /// Drops the owner's semaphore once nobody holds or waits for it. Clones are
    /// only made under the map lock, so a count of 1 (the map) is exact.
    fn release_owner(&self, owner: &OwnerId) {
        if let Ok(mut owners) = self.owners.lock() {
            if owners.get(owner).is_some_and(|s| Arc::strong_count(s) == 1) {
                owners.remove(owner);
            }
        }
    }

    #[cfg(test)]
    pub fn tracked_owners(&self) -> usize {
        self.owners.lock().map_or(usize::MAX, |o| o.len())
    }

    /// Waits up to the configured time for a connection slot of `owner` and one of
    /// the engine; then fails with [`Error::Busy`].
    pub async fn acquire(self: &Arc<Self>, owner: &OwnerId) -> Result<ConnectionPermit> {
        // Declared first so that on an early return the semaphore clone below is
        // dropped before the permit releases the owner's entry.
        let mut permit = ConnectionPermit {
            global: None,
            owner: None,
            slot: Some((self.clone(), owner.clone())),
        };
        let semaphore = {
            let mut owners = self
                .owners
                .lock()
                .map_err(|_| Error::Internal("connection limiter poisoned".into()))?;
            owners
                .entry(owner.clone())
                .or_insert_with(|| Arc::new(Semaphore::new(self.per_owner)))
                .clone()
        };
        let deadline = Instant::now() + self.wait;
        let busy = || {
            Error::Busy("too many connections to mail servers at once; try again shortly".into())
        };
        let closed = |_| Error::Internal("connection limiter closed".into());
        permit.owner = Some(
            tokio::time::timeout_at(deadline, semaphore.acquire_owned())
                .await
                .map_err(|_| busy())?
                .map_err(closed)?,
        );
        permit.global = Some(
            tokio::time::timeout_at(deadline, self.global.clone().acquire_owned())
                .await
                .map_err(|_| busy())?
                .map_err(closed)?,
        );
        Ok(permit)
    }
}

#[cfg(test)]
mod tests;
