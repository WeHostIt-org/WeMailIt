//! Detect Settings for a Mailcow server ([`Engine::detect_mailcow`]): the one
//! implementation behind the web setup's Detect Settings and the desktop app's.
//!
//! The person types the host name of their Mailcow server (the one of its
//! admin page; the desktop app uses `mail.<domain>` of the email address).
//! Mailcow puts every service on that host with fixed ports, so detection
//! asks exactly these, and nothing else:
//!
//! | Service | Where | Security |
//! |---|---|---|
//! | IMAP | `host:993` | TLS |
//! | SMTP submission | `host:587` | STARTTLS |
//! | ManageSieve (filters) | `host:4190` | STARTTLS |
//! | Calendars and contacts (`SOGo` DAV) | `https://host/SOGo/dav/` (port 443) | HTTPS |
//!
//! # How it connects
//!
//! 1. The name is looked up **once** (at most [`DetectTimes::lookup`]). More
//!    than [`MAX_ADDRESSES`] addresses: [`Detection::TooManyAddresses`].
//! 2. **Every** address it resolves to is vetted, all or nothing: a public
//!    unicast address is allowed; a private one (`10/8`, `172.16/12`,
//!    `192.168/16`, `fc00::/7`, also as an IPv4-mapped or NAT64 form) only when
//!    the person stated that the mail server is on a private network;
//!    loopback, link-local, shared (CGNAT), cloud metadata, multicast,
//!    documentation and other reserved addresses never. A name with a mix of
//!    public and private addresses is refused as a whole unless every one is
//!    allowed. This is narrower than saving the Mail Server, where an IP
//!    address typed as the host is allowed as it is: detection never reaches
//!    the machine WeMailIt runs on or the cloud platform's services, whatever
//!    is typed.
//! 3. The addresses are then checked again by a [`ConnectPolicy`] (the
//!    `server` preset plus exactly this host on the IMAP and SMTP ports, as
//!    the saved Mail Server would get). Refused there:
//!    [`Detection::NotAllowedByPolicy`].
//! 4. At most [`MAX_CONTACTED`] of them are **pinned**: the first one the
//!    name resolved to, and the first one of the other address family (IPv6
//!    and IPv4), if any. Every connection of the detection goes to one of
//!    exactly these through the normal dialer ([`Resolver::Pinned`]), which
//!    checks the policy again and that the connected peer is the vetted
//!    address. No second lookup happens, so a changed DNS answer (rebinding)
//!    cannot move a probe anywhere else, and one detection touches at most
//!    two addresses on four ports, however many the name has.
//! 5. The four services are asked at the same time, each within
//!    [`DetectTimes::probe`], all within [`DetectTimes::overall`]. A service
//!    that answered says goodbye (`LOGOUT`, `QUIT`) within a short limit of
//!    its own that never changes what was found.
//!
//! At most [`MAX_RUNNING_DETECTIONS`] detections run at once per engine,
//! whoever asks ([`crate::Error::Busy`] beyond).
//!
//! # What each probe does
//!
//! - **IMAP**: TLS (certificate checked against the platform trust store and
//!   the host name), the greeting, `LOGOUT`.
//! - **SMTP**: the greeting, `EHLO`, `STARTTLS` (refused if not offered), TLS
//!   with the certificate checked, `EHLO`, `QUIT`.
//! - **ManageSieve**: the capabilities, `STARTTLS` (refused if not offered), TLS
//!   with the certificate checked, `LOGOUT`.
//! - **DAV**: TLS with the certificate checked, exactly one `PROPFIND` (depth
//!   0) of `/SOGo/dav/` **without an `Authorization` header**, the answer read
//!   to at most [`DAV_ANSWER_CAP`] bytes. `207` (a `DAV` answer) or `401` (the
//!   service asks for a sign-in, as `SOGo` does) counts as found. **No
//!   redirect is followed**: a redirect, like any other answer, is
//!   [`Finding::NotOffered`] (a redirect from that address is no proof that
//!   `SOGo` is there; many web servers redirect every path).
//!
//! **No credentials are sent anywhere**, and no message, mailbox or calendar
//! is read. Nothing is selected for the person: an unencrypted connection is
//! never tried.
//!
//! A failed secure connection is told apart: a certificate that could not be
//! verified is [`Finding::CertificateProblem`]; a server that answers in plain
//! text on a port that needs TLS is [`Finding::NotEncrypted`]; a handshake
//! that broke off or found nothing in common is [`Finding::TlsFailed`]; a
//! trust store this machine cannot load is [`Finding::TrustStoreUnavailable`].
//! None of them is ever "found".
//!
//! # What comes back
//!
//! A [`Detection`]: a fixed outcome for the whole host and a [`Finding`] per
//! service. Nothing a server said, no address, no certificate detail and no
//! error text is part of it or of the log line. The log line is written also
//! when the detection is dropped before it ends (`outcome = "cancelled"`).
//!
//! [`Engine::detect_mailcow`]: crate::Engine::detect_mailcow

use std::net::IpAddr;
#[cfg(any(test, feature = "test-support"))]
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tokio::time::Instant;

use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
use crate::error::{Error, Result, TlsProblem};
use crate::imap::session::{Connector, Session};
use crate::net::{classify, AddressClass, ConnectPolicy, ConnectionPermit, Dialer, Resolver};

/// Where `SOGo` serves calendars and contacts on a Mailcow host.
pub(crate) const DAV_PATH: &str = crate::dav::SOGO_DAV_PATH;

/// Largest DAV answer read (the body of a `207` or `401`).
pub(crate) const DAV_ANSWER_CAP: usize = 64 * 1024;

/// Most addresses a name may resolve to (more: [`Detection::TooManyAddresses`]).
pub(crate) const MAX_ADDRESSES: usize = 16;

/// Most addresses one detection connects to: one per address family.
pub(crate) const MAX_CONTACTED: usize = 2;

/// Most detections running at once per engine ([`crate::Engine::detect_mailcow`]).
pub const MAX_RUNNING_DETECTIONS: usize = 2;

/// How long the goodbye (`LOGOUT`, `QUIT`) of a service that answered may take.
/// It never changes what was found.
const GOODBYE: Duration = Duration::from_secs(2);

/// The ports detection asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ports {
    pub imap: u16,
    pub smtp: u16,
    pub sieve: u16,
    pub dav: u16,
}

impl Ports {
    /// Mailcow's fixed ports.
    pub(crate) const MAILCOW: Self = Self {
        imap: 993,
        smtp: 587,
        sieve: crate::managesieve::DEFAULT_PORT,
        dav: crate::dav::DAV_PORT,
    };
}

/// What one service gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Finding {
    /// The service answered as expected over a verified encrypted connection.
    Found,
    /// Nothing answered there in time (no connection, the connection broke
    /// before anything was said, or no answer).
    NotReachable,
    /// Something answered, but not this service (another protocol, no
    /// `STARTTLS` offered, not a DAV address, a redirect).
    NotOffered,
    /// Something answered in plain text on a port that needs TLS.
    NotEncrypted,
    /// The certificate could not be verified (untrusted, expired, for another
    /// name, or none).
    CertificateProblem,
    /// The secure connection broke off while it was set up, or the two sides
    /// agreed on no TLS version or cipher.
    TlsFailed,
    /// This machine's trust store could not be loaded, so no certificate can
    /// be checked.
    TrustStoreUnavailable,
    /// Not asked, because the host itself was refused or not found.
    NotChecked,
}

impl Finding {
    /// The wire and log name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Found => "found",
            Self::NotReachable => "not_reachable",
            Self::NotOffered => "not_offered",
            Self::NotEncrypted => "not_encrypted",
            Self::CertificateProblem => "certificate_problem",
            Self::TlsFailed => "tls_failed",
            Self::TrustStoreUnavailable => "trust_store_unavailable",
            Self::NotChecked => "not_checked",
        }
    }
}

/// What each Mailcow service gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MailcowServices {
    /// IMAP, `host:993`, TLS.
    pub imap: Finding,
    /// SMTP submission, `host:587`, STARTTLS.
    pub smtp: Finding,
    /// ManageSieve, `host:4190`, STARTTLS.
    pub sieve: Finding,
    /// `SOGo` DAV, `https://host/SOGo/dav/`.
    pub dav: Finding,
}

impl MailcowServices {
    const NOT_CHECKED: Self = Self {
        imap: Finding::NotChecked,
        smtp: Finding::NotChecked,
        sieve: Finding::NotChecked,
        dav: Finding::NotChecked,
    };

    /// How many services were found.
    pub fn found(&self) -> usize {
        [self.imap, self.smtp, self.sieve, self.dav]
            .into_iter()
            .filter(|f| *f == Finding::Found)
            .count()
    }
}

/// The outcome of a detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detection {
    /// The host was looked up, allowed and asked; see each service.
    Checked(MailcowServices),
    /// The name could not be looked up (no such name, or no answer in time).
    NameNotFound,
    /// The name resolves to a private address, and the person did not state
    /// that the mail server is on a private network.
    PrivateNetworkNeeded,
    /// The name resolves to an address detection never connects to
    /// (loopback, link-local, shared, cloud metadata, reserved …).
    AddressNotAllowed,
    /// The name resolves to more than [`MAX_ADDRESSES`] addresses.
    TooManyAddresses,
    /// The connect policy refused the host (its ports or addresses), although
    /// the address rule above allowed it.
    NotAllowedByPolicy,
}

impl Detection {
    /// The wire and log name of the outcome.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Checked(_) => "checked",
            Self::NameNotFound => "name_not_found",
            Self::PrivateNetworkNeeded => "private_network_needed",
            Self::AddressNotAllowed => "address_not_allowed",
            Self::TooManyAddresses => "too_many_addresses",
            Self::NotAllowedByPolicy => "not_allowed_by_policy",
        }
    }

    /// Each service's finding ([`Finding::NotChecked`] unless checked).
    pub fn services(&self) -> MailcowServices {
        match self {
            Self::Checked(s) => *s,
            _ => MailcowServices::NOT_CHECKED,
        }
    }
}

/// Time limits of a detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DetectTimes {
    /// Looking the name up.
    pub lookup: Duration,
    /// One service, from connecting to its answer.
    pub probe: Duration,
    /// The whole detection (the goodbyes aside).
    pub overall: Duration,
}

impl Default for DetectTimes {
    fn default() -> Self {
        Self {
            lookup: Duration::from_secs(5),
            probe: Duration::from_secs(10),
            overall: Duration::from_secs(15),
        }
    }
}

/// How an engine's detections connect: Mailcow's ports and the platform trust
/// store, or (tests, the `test-support` feature) local listeners.
#[derive(Debug, Clone, Default)]
pub(crate) struct DetectSetup {
    #[cfg(any(test, feature = "test-support"))]
    test: Option<DetectTest>,
}

/// Test listeners: their ports, a trust root, loopback addresses allowed.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Clone)]
struct DetectTest {
    tls: Option<crate::tls::TlsSource>,
    ports: Ports,
    resolver: Option<Resolver>,
    times: Option<DetectTimes>,
}

// `self` holds the test listeners only in test builds.
#[cfg_attr(not(any(test, feature = "test-support")), allow(clippy::unused_self))]
impl DetectSetup {
    /// Local listeners on `ports`, trusted with `tls`; loopback addresses
    /// allowed.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn for_tests(tls: Option<Arc<rustls::ClientConfig>>, ports: Ports) -> Self {
        Self {
            test: Some(DetectTest {
                tls: tls.map(crate::tls::TlsSource::Fixed),
                ports,
                resolver: None,
                times: None,
            }),
        }
    }

    /// This setup resolving names with `resolver` (a test's table), if any.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub(crate) fn with_resolver(mut self, resolver: Option<Resolver>) -> Self {
        if let (Some(t), Some(r)) = (self.test.as_mut(), resolver) {
            t.resolver = Some(r);
        }
        self
    }

    /// This setup with a fixed resolver and other times (unit tests).
    #[cfg(test)]
    fn with(mut self, resolver: Resolver, times: DetectTimes) -> Self {
        if let Some(t) = self.test.as_mut() {
            t.resolver = Some(resolver);
            t.times = Some(times);
        }
        self
    }

    /// This setup with another TLS source (unit tests: a trust store that
    /// cannot be loaded).
    #[cfg(test)]
    fn with_tls_source(mut self, source: crate::tls::TlsSource) -> Self {
        if let Some(t) = self.test.as_mut() {
            t.tls = Some(source);
        }
        self
    }

    fn ports(&self) -> Ports {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(t) = &self.test {
            return t.ports;
        }
        Ports::MAILCOW
    }

    fn times(&self) -> DetectTimes {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(times) = self.test.as_ref().and_then(|t| t.times) {
            return times;
        }
        DetectTimes::default()
    }

    #[cfg_attr(not(any(test, feature = "test-support")), allow(clippy::unused_self))] // a fixed resolver in tests only
    fn resolver(&self) -> Resolver {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(r) = self.test.as_ref().and_then(|t| t.resolver.clone()) {
            return r;
        }
        Resolver::System
    }

    /// Whether loopback addresses are allowed (test listeners only).
    fn loopback_allowed(&self) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        {
            self.test.is_some()
        }
        #[cfg(not(any(test, feature = "test-support")))]
        {
            false
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    fn test_tls(&self) -> Option<crate::tls::TlsSource> {
        self.test.as_ref().and_then(|t| t.tls.clone())
    }

    fn imap_connector(&self, dialer: &Dialer) -> Connector {
        let connector = Connector::default().with_dialer(dialer.clone());
        #[cfg(any(test, feature = "test-support"))]
        let connector = match self.test_tls() {
            Some(tls) => connector.with_tls(tls),
            None => connector,
        };
        connector.with_typed_tls_failures()
    }

    fn smtp_connector(&self, dialer: &Dialer) -> crate::smtp::client::SmtpConnector {
        let connector = crate::smtp::client::SmtpConnector::default().with_dialer(dialer.clone());
        #[cfg(any(test, feature = "test-support"))]
        let connector = match self.test_tls() {
            Some(tls) => connector.with_tls(tls),
            None => connector,
        };
        connector.with_typed_tls_failures()
    }

    fn sieve_connector(&self, dialer: &Dialer) -> crate::managesieve::ManageSieveConnector {
        let connector = crate::managesieve::ManageSieveConnector::with_dialer(dialer.clone());
        #[cfg(any(test, feature = "test-support"))]
        let connector = match &self.test {
            Some(t) => {
                let connector = connector.with_sieve_port(t.ports.sieve);
                match t.tls.clone() {
                    Some(tls) => connector.with_tls(tls),
                    None => connector,
                }
            }
            None => connector,
        };
        connector.with_typed_tls_failures()
    }

    fn dav_connector(&self, dialer: &Dialer) -> crate::dav::client::DavConnector {
        let connector = crate::dav::client::DavConnector::new(dialer.clone());
        #[cfg(any(test, feature = "test-support"))]
        let connector = match &self.test {
            Some(t) => {
                let connector = connector.with_port(t.ports.dav);
                match t.tls.clone() {
                    Some(tls) => connector.with_tls(tls),
                    None => connector,
                }
            }
            None => connector,
        };
        connector.with_typed_tls_failures()
    }
}

/// Whether a host name would be read as a number by `inet_aton`-style
/// resolvers (`127.1`, `0x7f`, `2130706433`): the server's own rule for host
/// names, so both refuse the same names.
fn looks_numeric(host: &str) -> bool {
    let number = |l: &str| match l.strip_prefix("0x") {
        Some(h) => h.bytes().all(|b| b.is_ascii_hexdigit()),
        None => !l.is_empty() && l.bytes().all(|b| b.is_ascii_digit()),
    };
    let last = host.rsplit('.').next().unwrap_or("");
    last.bytes().all(|b| b.is_ascii_digit()) || host.split('.').all(number)
}

/// The host as typed, normalised for connecting and TLS: trimmed, without
/// brackets around an IPv6 address or a trailing dot, lower case, an IP
/// address in its canonical form. `None` when it is not a host name or IP
/// address.
pub(crate) fn normalise(host: &str) -> Option<String> {
    let host = host.trim().trim_end_matches('.');
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host)
        .to_ascii_lowercase();
    if host.is_empty() || host.len() > 253 {
        return None;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Some(ip.to_canonical().to_string());
    }
    let name_ok = host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    });
    (name_ok && !looks_numeric(&host)).then_some(host)
}

/// Whether detection may connect to `ip`; the refusal otherwise.
fn refusal(ip: IpAddr, private_network: bool, loopback: bool) -> Option<Detection> {
    match classify(ip) {
        AddressClass::Public => None,
        AddressClass::Private if private_network => None,
        AddressClass::Private => Some(Detection::PrivateNetworkNeeded),
        AddressClass::Loopback if loopback => None,
        _ => Some(Detection::AddressNotAllowed),
    }
}

/// The connect policy of a detection: the `server` preset plus exactly `host`
/// on the IMAP and SMTP ports, as a saved Mail Server at `host` gets (the
/// filter and DAV services are vetted as the IMAP endpoint).
fn policy_for(host: &str, ports: Ports, private_network: bool) -> Result<ConnectPolicy> {
    ConnectPolicy::server()
        .allow_endpoint(host, ports.imap, private_network)?
        .allow_endpoint(host, ports.smtp, private_network)
}

/// The addresses a detection connects to, out of the vetted `addrs` in the
/// order they resolved: the first one, and the first one of the other
/// family, if any ([`MAX_CONTACTED`]).
fn contacted(addrs: &[IpAddr]) -> Vec<IpAddr> {
    let Some(first) = addrs.first().copied() else {
        return Vec::new();
    };
    let other = addrs
        .iter()
        .copied()
        .find(|ip| ip.is_ipv4() != first.is_ipv4());
    let picked: Vec<IpAddr> = std::iter::once(first).chain(other).collect();
    debug_assert!(picked.len() <= MAX_CONTACTED);
    picked
}

/// Writes the log line of a detection, also when it is dropped before it
/// ends (the caller went away): then `outcome = "cancelled"`.
struct LogLine {
    done: bool,
}

impl LogLine {
    fn finished(mut self, detection: Detection) {
        self.done = true;
        let services = detection.services();
        tracing::info!(
            operation = "detect_mailcow",
            outcome = detection.as_str(),
            imap = services.imap.as_str(),
            smtp = services.smtp.as_str(),
            sieve = services.sieve.as_str(),
            dav = services.dav.as_str(),
            "Detect Settings finished"
        );
    }
}

impl Drop for LogLine {
    fn drop(&mut self) {
        if !self.done {
            tracing::info!(
                operation = "detect_mailcow",
                outcome = "cancelled",
                "Detect Settings cancelled before it ended"
            );
        }
    }
}

/// Runs one detection. `Err` only for a host that is not a host name or IP
/// address.
pub(crate) async fn detect(
    setup: &DetectSetup,
    host: &str,
    private_network: bool,
) -> Result<Detection> {
    let host = normalise(host)
        .ok_or_else(|| Error::invalid_config("host", "not a host name or IP address"))?;
    let log = LogLine { done: false };
    let times = setup.times();
    let deadline = Instant::now() + times.overall;
    let ports = setup.ports();
    // The four probes' state together is large: kept on the heap.
    let detection = Box::pin(run(setup, &host, private_network, ports, times, deadline)).await;
    log.finished(detection);
    Ok(detection)
}

async fn run(
    setup: &DetectSetup,
    host: &str,
    private_network: bool,
    ports: Ports,
    times: DetectTimes,
    deadline: Instant,
) -> Detection {
    // 1. One lookup; the order of the answer is kept.
    let resolver = setup.resolver();
    let lookup = tokio::time::timeout(times.lookup, resolver.resolve(host, ports.imap));
    let mut ips: Vec<IpAddr> = Vec::new();
    match lookup.await {
        Ok(Ok(addrs)) => {
            for ip in addrs.iter().map(std::net::SocketAddr::ip) {
                if !ips.contains(&ip) {
                    ips.push(ip);
                }
            }
        }
        _ => return Detection::NameNotFound,
    }
    if ips.is_empty() {
        return Detection::NameNotFound;
    }
    if ips.len() > MAX_ADDRESSES {
        return Detection::TooManyAddresses;
    }
    // 2. Every address, all or nothing: a never-allowed address wins over a
    // private one.
    let refusals: Vec<Detection> = ips
        .iter()
        .filter_map(|ip| refusal(*ip, private_network, setup.loopback_allowed()))
        .collect();
    if refusals.contains(&Detection::AddressNotAllowed) {
        return Detection::AddressNotAllowed;
    }
    if !refusals.is_empty() {
        return Detection::PrivateNetworkNeeded;
    }
    // 3. The policy, for every address.
    let Ok(policy) = policy_for(host, ports, private_network) else {
        return Detection::NotAllowedByPolicy;
    };
    let allowed = ips.iter().all(|ip| {
        policy.check_connect(host, ports.imap, *ip).is_ok()
            && policy.check_connect(host, ports.smtp, *ip).is_ok()
    });
    if !allowed {
        return Detection::NotAllowedByPolicy;
    }
    // 4. Pinned, to at most two of them.
    let dialer = Dialer::with_resolver(
        policy,
        Resolver::Pinned {
            host: host.to_owned(),
            addrs: contacted(&ips).into(),
        },
    );
    // 5. All four at once.
    let imap = ServerEndpoint::new(host, ports.imap, TransportSecurity::Tls);
    let smtp = ServerEndpoint::new(host, ports.smtp, TransportSecurity::StartTls);
    let imap_connector = setup.imap_connector(&dialer);
    let smtp_connector = setup.smtp_connector(&dialer);
    let sieve_connector = setup.sieve_connector(&dialer);
    let dav_connector = setup.dav_connector(&dialer);
    let end = (Instant::now() + times.probe).min(deadline);
    let (imap_found, smtp_found, sieve_found, dav_found) = tokio::join!(
        probe(
            end,
            connect_imap(&imap_connector, &imap, None),
            |session: Session| session.logout(),
        ),
        probe(
            end,
            smtp_connector.connect(&smtp),
            super::smtp::client::SmtpSession::quit,
        ),
        probe(
            end,
            sieve_connector.connect_to_mail_host(&imap),
            |session| { session.logout() }
        ),
        bounded(end, probe_dav(&dav_connector, &imap, end)),
    );
    Detection::Checked(MailcowServices {
        imap: imap_found,
        smtp: smtp_found,
        sieve: sieve_found,
        dav: dav_found,
    })
}

/// One service: `connect` before `end` decides the finding (out of time is
/// [`Finding::NotReachable`]); a session that answered then says `goodbye`
/// within [`GOODBYE`], which never changes the finding.
async fn probe<S, G>(
    end: Instant,
    connect: impl std::future::Future<Output = Result<S>>,
    goodbye: impl FnOnce(S) -> G,
) -> Finding
where
    G: std::future::Future<Output = ()>,
{
    match tokio::time::timeout_at(end, connect).await {
        Err(_) => Finding::NotReachable,
        Ok(Err(e)) => finding_of(&e),
        Ok(Ok(session)) => {
            let _ = tokio::time::timeout(GOODBYE, goodbye(session)).await;
            Finding::Found
        }
    }
}

/// `probe` before `end`; out of time is [`Finding::NotReachable`].
async fn bounded(end: Instant, probe: impl std::future::Future<Output = Finding>) -> Finding {
    tokio::time::timeout_at(end, probe)
        .await
        .unwrap_or(Finding::NotReachable)
}

fn finding_of(err: &Error) -> Finding {
    match err {
        Error::Connect { source, .. } => finding_of(source),
        Error::TlsSetup { problem, .. } => match problem {
            TlsProblem::Certificate => Finding::CertificateProblem,
            TlsProblem::NotTls => Finding::NotEncrypted,
            TlsProblem::TrustStore => Finding::TrustStoreUnavailable,
            _ => Finding::TlsFailed,
        },
        Error::Tls(_) => Finding::TlsFailed,
        Error::Io { .. } | Error::Timeout(_) | Error::PolicyDenied(_) => Finding::NotReachable,
        // Not encrypted after all (no STARTTLS), another protocol, a refusal.
        _ => Finding::NotOffered,
    }
}

/// Connects to an IMAP server at `imap` (TLS, or STARTTLS on a plain
/// connection) through `connector`'s dialer, checks the certificate and reads
/// the greeting. **No credentials are sent.** `permit` is held for the
/// connection.
async fn connect_imap(
    connector: &Connector,
    imap: &ServerEndpoint,
    permit: Option<ConnectionPermit>,
) -> Result<Session> {
    connector.check_transport(imap)?;
    let mut session = connector
        .connect(imap)
        .await
        .map_err(Error::connect("IMAP"))?;
    if let Some(permit) = permit {
        session.hold(permit);
    }
    Ok(session)
}

/// Whether an IMAP server answers at `imap` ([`connect_imap`]), then logs out
/// within [`GOODBYE`]. **No credentials are sent.** For
/// [`crate::Engine::probe_imap`].
pub(crate) async fn probe_imap(
    connector: &Connector,
    imap: &ServerEndpoint,
    permit: Option<ConnectionPermit>,
) -> Result<()> {
    let session = connect_imap(connector, imap, permit).await?;
    let _ = tokio::time::timeout(GOODBYE, session.logout()).await;
    Ok(())
}

/// Asks `/SOGo/dav/` once without credentials; follows no redirect.
async fn probe_dav(
    connector: &crate::dav::client::DavConnector,
    imap: &ServerEndpoint,
    deadline: Instant,
) -> Finding {
    let mut config = AccountConfig::mailcow("-", "-@-", imap.host.clone());
    config.imap = imap.clone();
    let mut session = match connector.open_anonymous(&config, deadline).await {
        Ok(s) => s,
        Err(e) => return finding_of(&e),
    };
    let Ok(url) = session.endpoint().url(DAV_PATH) else {
        return Finding::NotOffered;
    };
    let body = crate::dav::xml::propfind(&[("d", "resourcetype")]);
    match session
        .send(crate::dav::client::DavRequest::propfind(
            url,
            "0",
            body,
            DAV_ANSWER_CAP,
        ))
        .await
    {
        Ok(r) if r.redirect_refused => Finding::NotOffered,
        Ok(r) if matches!(r.status, 207 | 401) => Finding::Found,
        Ok(_) => Finding::NotOffered,
        Err(e) => finding_of(&e),
    }
}

#[cfg(test)]
mod tests;
