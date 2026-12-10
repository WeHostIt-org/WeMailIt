//! An authenticated IMAP session: connect (implicit TLS or STARTTLS), capabilities,
//! login, `LIST`, `SELECT`, `UID SEARCH` and `UID FETCH`, and `IDLE` (RFC 2177)
//! for inbox watching ([`Session::idle`]).

use std::collections::HashSet;
use std::fmt::Write as _;
use std::future::Future;
use std::ops::RangeInclusive;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use imap_proto::{
    AttributeValue, BodyStructure, MailboxDatum, MessageSection, NameAttribute, Response,
    ResponseCode, SectionPath, Status,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use zeroize::Zeroizing;

use super::conn::{
    append_uid_of, capability_strings, duplicate_uid, exceeds_nesting, parse_response,
    parse_tagged, top_level_uid, Command, Connection, CopyUid, Limits, Tagged, TaggedStatus,
    Untagged, MAX_NESTING,
};
use super::search::{Newest, SearchAnswer, SearchProgram};
use super::utf7;
use crate::config::{ServerEndpoint, TransportSecurity};
use crate::error::{server_text, Error, Result};
use crate::mime::decode_header_text;
use crate::model::{EmailAddress, FolderRole};
use crate::net::{ConnectionPermit, Dialer};
use crate::secret::Secret;
use crate::store::RemoteFolder;
pub(crate) use crate::tls::Io;
use crate::tls::TlsConfigCache;
use crate::watch::Activity;

/// Opens IMAP sessions. Holds the TLS configuration and the dialer that applies
/// the [`ConnectPolicy`](crate::ConnectPolicy).
#[derive(Debug)]
pub(crate) struct Connector {
    tls: TlsConfigCache,
    dialer: Dialer,
    timeout: Duration,
    /// Allows `TransportSecurity::None`. Exists only in test builds, so production
    /// code cannot open an unencrypted connection whatever the account config says.
    #[cfg(test)]
    pub allow_plaintext: bool,
}

impl Default for Connector {
    fn default() -> Self {
        Self {
            tls: TlsConfigCache::default(),
            dialer: Dialer::default(),
            timeout: Duration::from_secs(60),
            #[cfg(test)]
            allow_plaintext: false,
        }
    }
}

impl Connector {
    /// Tests: the desktop policy (the fake servers listen on 127.0.0.1).
    #[cfg(test)]
    pub fn for_tests(tls: crate::tls::TlsSource, allow_plaintext: bool) -> Self {
        Self {
            tls: TlsConfigCache::new(tls),
            dialer: Dialer::new(crate::net::ConnectPolicy::desktop()),
            timeout: Duration::from_secs(10),
            allow_plaintext,
        }
    }

    /// Replaces the dialer (the engine sets its policy).
    pub fn with_dialer(mut self, dialer: Dialer) -> Self {
        self.dialer = dialer;
        self
    }

    /// The connect policy this connector applies right now.
    pub fn policy(&self) -> std::sync::Arc<crate::net::ConnectPolicy> {
        self.dialer.policy()
    }

    /// The dialer (shared with the SMTP connector; replacing its policy affects both).
    pub fn dialer(&self) -> &Dialer {
        &self.dialer
    }

    /// Replaces the TLS source (the `test-support` feature: trust a test root).
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_tls(mut self, source: crate::tls::TlsSource) -> Self {
        self.tls = TlsConfigCache::new(source);
        self
    }

    /// TLS failures are told apart ([`Error::TlsSetup`]): Detect Settings.
    pub(crate) fn with_typed_tls_failures(mut self) -> Self {
        self.tls = self.tls.typed_copy();
        self
    }

    /// Whether this connector accepts the endpoint's transport security.
    #[cfg_attr(not(test), allow(clippy::unused_self))]
    pub fn check_transport(&self, endpoint: &ServerEndpoint) -> Result<()> {
        match endpoint.security {
            TransportSecurity::Tls | TransportSecurity::StartTls => Ok(()),
            TransportSecurity::None => {
                #[cfg(test)]
                if self.allow_plaintext {
                    return Ok(());
                }
                Err(Error::Insecure(
                    "unencrypted IMAP connections are not supported; use TLS or STARTTLS".into(),
                ))
            }
        }
    }

    /// Connects (under the connect policy), secures the connection and reads the
    /// capabilities. Does not log in.
    pub async fn connect(&self, endpoint: &ServerEndpoint) -> Result<Session> {
        self.check_transport(endpoint)?;
        let host = endpoint.host.trim();
        let tcp = self
            .dialer
            .connect(host, endpoint.port, self.timeout)
            .await?;

        let (conn, caps): (Connection<Box<dyn Io>>, Option<Vec<String>>) = match endpoint.security {
            TransportSecurity::Tls => {
                let tls = self.handshake(host, tcp).await?;
                let mut conn = Connection::new(tls, self.timeout);
                let caps = read_greeting(&mut conn).await?;
                (conn, caps)
            }
            TransportSecurity::StartTls => {
                let mut plain = Connection::new(tcp, self.timeout);
                let greeting_caps = read_greeting(&mut plain).await?;
                let caps = match greeting_caps {
                    Some(c) => c,
                    None => query_capabilities(&mut plain).await?,
                };
                if !caps.iter().any(|c| c == "STARTTLS") {
                    return Err(Error::Insecure("the server does not offer STARTTLS".into()));
                }
                plain
                    .run(&Command::new("STARTTLS"), false, &[], |_| {})
                    .await?
                    .ok_or_fail("STARTTLS")?;
                let tcp = plain.into_inner()?;
                let tls = self.handshake(host, tcp).await?;
                // Capabilities from before STARTTLS must be discarded (RFC 3501 6.2.1).
                (Connection::new(tls, self.timeout), None)
            }
            TransportSecurity::None => {
                let mut conn: Connection<Box<dyn Io>> =
                    Connection::new(Box::new(tcp), self.timeout);
                let caps = read_greeting(&mut conn).await?;
                (conn, caps)
            }
        };

        let mut session = Session {
            conn,
            caps: HashSet::new(),
            qresync_enabled: false,
            selected: false,
            unsolicited: Unsolicited::default(),
            keyword_rules: None,
            permit: None,
            activity: None,
            idled: false,
            idling: None,
        };
        match caps {
            Some(caps) => session.set_caps(caps),
            None => session.refresh_capabilities().await?,
        }
        if !session.has("IMAP4REV1") && !session.has("IMAP4REV2") {
            return Err(Error::protocol(
                "server is not an IMAP4rev1/IMAP4rev2 server",
            ));
        }
        Ok(session)
    }

    async fn handshake(&self, host: &str, tcp: TcpStream) -> Result<Box<dyn Io>> {
        self.tls
            .handshake(host, "imap.host", tcp, self.timeout)
            .await
    }
}

/// Reads the server greeting. Returns capabilities if the greeting carried them.
async fn read_greeting<S: AsyncRead + AsyncWrite + Unpin>(
    conn: &mut Connection<S>,
) -> Result<Option<Vec<String>>> {
    let raw = conn.read_response().await?;
    match parse_response(&raw) {
        Some(Response::Data { status, outcome }) => match status {
            Status::Ok => Ok(match &outcome.code {
                Some(ResponseCode::Capabilities(c)) => Some(capability_strings(c)),
                _ => None,
            }),
            // PREAUTH would skip authentication and, with STARTTLS, TLS too.
            Status::PreAuth => Err(Error::Insecure(
                "server greeted with PREAUTH; refusing an unauthenticated session".into(),
            )),
            Status::Bye => Err(Error::CommandFailed {
                command: "greeting",
                code: None,
                reason: server_text(outcome.information.as_deref().unwrap_or("")),
            }),
            Status::No | Status::Bad => Err(Error::protocol("unexpected server greeting")),
        },
        _ => Err(Error::protocol("unexpected server greeting")),
    }
}

async fn query_capabilities<S: AsyncRead + AsyncWrite + Unpin>(
    conn: &mut Connection<S>,
) -> Result<Vec<String>> {
    let mut caps = Vec::new();
    conn.run(&Command::new("CAPABILITY"), false, &[], |u| {
        if let Untagged::Parsed(Response::Capabilities(c)) = u {
            caps = capability_strings(&c);
        }
    })
    .await?
    .ok_or_fail("CAPABILITY")?;
    Ok(caps)
}

/// Mailbox state reported by `SELECT`.
// Independent facts the server reports about the mailbox, not states.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Selected {
    pub exists: u32,
    pub uidvalidity: Option<u32>,
    pub uidnext: Option<u32>,
    pub highestmodseq: Option<u64>,
    /// The mailbox does not support mod-sequences (`[NOMODSEQ]`).
    pub nomodseq: bool,
    /// The server opened the mailbox read-only (`[READ-ONLY]`, always for `EXAMINE`).
    pub read_only: bool,
    /// `PERMANENTFLAGS` allows storing the `$Junk` and `$NotJunk` keywords (it lists
    /// both, or `\*`).
    pub junk_keywords: bool,
    /// `PERMANENTFLAGS` allows storing the `$Forwarded` keyword (it lists it,
    /// or `\*`).
    pub forwarded_keyword: bool,
    /// `PERMANENTFLAGS` allows storing `\Answered` (it lists it).
    ///
    /// A server that sends no `PERMANENTFLAGS` at all allows every flag here and
    /// in the two fields above: RFC 3501 section 7.1 says that "if this is
    /// missing, the client should assume that all flags can be changed
    /// permanently". A store the server still refuses is only logged.
    pub answered_flag: bool,
}

/// A flag the engine stores. Flags never come from callers as text: commands are
/// built only from these atoms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StoreFlag {
    Seen,
    Answered,
    Flagged,
    Deleted,
    Forwarded,
    Junk,
    NotJunk,
}

impl StoreFlag {
    pub(crate) const fn atom(self) -> &'static str {
        match self {
            Self::Seen => "\\Seen",
            Self::Answered => "\\Answered",
            Self::Flagged => "\\Flagged",
            Self::Deleted => "\\Deleted",
            Self::Forwarded => "$Forwarded",
            Self::Junk => "$Junk",
            Self::NotJunk => "$NotJunk",
        }
    }
}

/// The WeMailIt draft headers of a stored message, as [`Session::draft_marks`]
/// reads them. Only an exact, single, well-formed header counts: anything else
/// leaves the field `None`, so a message is treated as WeMailIt's own draft only
/// when there is no doubt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DraftMarks {
    /// `X-WeMailIt-Draft-Id`: set when the message has exactly one such header
    /// and its value is 32 lowercase hex digits.
    pub draft_id: Option<String>,
    /// Whether the message has any `X-WeMailIt-Draft-Id` header at all (also
    /// an unusable or repeated one).
    pub any_id: bool,
    /// `X-WeMailIt-Draft-Rev`: set when there is exactly one, a number.
    pub revision: Option<u32>,
    /// `Message-ID` without angle brackets, when there is exactly one.
    pub message_id: Option<String>,
    /// `RFC822.SIZE`, when the server sent it (filled in by
    /// [`Session::draft_marks`], not by [`Self::parse`]).
    pub size: Option<u64>,
    /// Whether it carries `\Deleted` (filled in by [`Session::draft_marks`]).
    pub deleted: bool,
}

impl DraftMarks {
    /// Reads the fields from a header block (`BODY[HEADER.FIELDS ...]`).
    pub(crate) fn parse(header: &[u8]) -> Self {
        let text = String::from_utf8_lossy(header);
        let mut fields: Vec<(String, String)> = Vec::new();
        for line in text.split('\n') {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.starts_with(' ') || line.starts_with('\t') {
                if let Some((_, value)) = fields.last_mut() {
                    value.push(' ');
                    value.push_str(line.trim());
                }
                continue;
            }
            if let Some((name, value)) = line.split_once(':') {
                fields.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
            }
        }
        let single = |name: &str| {
            let mut values = fields.iter().filter(|(n, _)| n == name).map(|(_, v)| v);
            match (values.next(), values.next()) {
                (Some(v), None) => Some(v.clone()),
                _ => None,
            }
        };
        let any_id = fields.iter().any(|(n, _)| n == "x-wemailit-draft-id");
        let draft_id = single("x-wemailit-draft-id").filter(|v| is_draft_id(v));
        let revision = single("x-wemailit-draft-rev").and_then(|v| {
            (!v.is_empty() && v.len() <= 9 && v.bytes().all(|b| b.is_ascii_digit()))
                .then(|| v.parse().ok())
                .flatten()
        });
        let message_id = single("message-id").and_then(|v| {
            let v = v.trim();
            let inner = v.strip_prefix('<').and_then(|v| v.strip_suffix('>'))?;
            // No U+0000 either: it cannot be stored ([`crate::nul_text`]), and
            // WeMailIt's own ids never hold one.
            (!inner.is_empty() && !inner.contains(['<', '>', ' ', '\0'])).then(|| inner.to_owned())
        });
        Self {
            draft_id,
            any_id,
            revision,
            message_id,
            size: None,
            deleted: false,
        }
    }
}

/// Whether `value` is a draft id: exactly 32 lowercase hex digits.
pub(crate) fn is_draft_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The result of a command that changes messages: the tagged completion (not yet
/// checked), the `FETCH` responses for the UIDs it named, and a `COPYUID` code
/// from an untagged `OK` or the completion.
#[derive(Debug, Clone)]
pub(crate) struct Changed {
    pub done: Tagged,
    pub fetched: Vec<Fetched>,
    pub copy_uid: Option<CopyUid>,
}

/// A decoded `ENVELOPE`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct EnvelopeData {
    pub date: Option<String>,
    pub subject: Option<String>,
    pub from: Vec<EmailAddress>,
    pub to: Vec<EmailAddress>,
    pub cc: Vec<EmailAddress>,
    pub in_reply_to: Option<String>,
    pub message_id: Option<String>,
}

/// One `FETCH` response, owned.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Fetched {
    pub uid: u32,
    pub flags: Option<Vec<String>>,
    pub modseq: Option<u64>,
    pub size: Option<u32>,
    pub internal_date: Option<String>,
    pub envelope: Option<EnvelopeData>,
    /// Derived from `BODYSTRUCTURE`.
    pub has_attachments: Option<bool>,
    /// Derived from `BODYSTRUCTURE`: a calendar part is in it.
    pub has_calendar: Option<bool>,
    /// Derived from `BODYSTRUCTURE`: its parts' file names
    /// ([`attachment_names`]).
    pub attachment_names: Option<Vec<String>>,
    /// `BODY[HEADER.FIELDS (...)]` or `BODY[HEADER]`.
    pub header: Option<Vec<u8>>,
    /// `BODY[TEXT]` (possibly partial).
    pub text: Option<Vec<u8>>,
}

/// Mailbox changes the server reported on its own while commands ran.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Unsolicited {
    /// UID ranges reported as `VANISHED` (QRESYNC), kept as ranges: a range can be
    /// huge, and only UIDs stored locally matter. At most [`MAX_VANISHED_RANGES`];
    /// beyond that `expunged` is set instead, which makes the sync compare UID lists.
    pub vanished: Vec<RangeInclusive<u32>>,
    /// Whether a sequence-number `EXPUNGE` arrived (cannot be mapped to a UID).
    pub expunged: bool,
    /// Flag changes reported in unsolicited `FETCH` responses that carried a UID
    /// (only UID, flags and mod-sequence are kept). At most
    /// [`MAX_UNSOLICITED_FLAG_UPDATES`] entries and [`MAX_UNSOLICITED_FLAG_BYTES`]
    /// of flag text.
    pub flag_updates: Vec<Fetched>,
    /// Flag text bytes held in `flag_updates`.
    pub flag_bytes: usize,
    /// Unsolicited flag data was dropped (over a budget, or a flag list over
    /// [`MAX_KEYWORDS`] / [`MAX_KEYWORD_LEN`]): local flags may be stale, so the
    /// sync must not record the server's mod-sequence and the next sync fetches all
    /// flags again.
    pub flags_dropped: bool,
    /// Latest `EXISTS` count.
    pub exists: Option<u32>,
}

/// An IMAP session after connect.
pub(crate) struct Session {
    conn: Connection<Box<dyn Io>>,
    caps: HashSet<String>,
    qresync_enabled: bool,
    /// Whether a mailbox is selected. Mailbox data (`VANISHED`, `EXPUNGE`,
    /// `FETCH`, `EXISTS`) arriving while none is selected is ignored.
    selected: bool,
    unsolicited: Unsolicited,
    /// What the selected mailbox's `PERMANENTFLAGS` says about keywords
    /// (tags, D8): `None` until a mailbox is selected.
    keyword_rules: Option<crate::tags::KeywordRules>,
    /// The connection's share of the engine's connection limits.
    #[allow(dead_code)] // held for its Drop
    permit: Option<ConnectionPermit>,
    /// Where changing commands mark WeMailIt's own changes of the account's
    /// mail ([`crate::watch::Activity`]).
    activity: Option<Arc<Activity>>,
    /// Whether an `IDLE` was accepted (`+`) on this connection.
    idled: bool,
    /// The tag of the `IDLE` that is on (no `DONE` sent yet).
    idling: Option<String>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("caps", &self.caps)
            .field("qresync_enabled", &self.qresync_enabled)
            .finish_non_exhaustive()
    }
}

/// Most `VANISHED` ranges kept per sync step (see [`Unsolicited::vanished`]).
pub(crate) const MAX_VANISHED_RANGES: usize = 100_000;
/// Most unsolicited flag updates kept per sync step; later ones are dropped (and
/// force a full flag resync, see [`Unsolicited::flags_dropped`]).
pub(crate) const MAX_UNSOLICITED_FLAG_UPDATES: usize = 100_000;
/// Most bytes of flag text kept from unsolicited flag updates per sync step. The
/// per-command byte limit resets with every command, so this bounds what a server
/// can make the session accumulate across many commands.
pub(crate) const MAX_UNSOLICITED_FLAG_BYTES: usize = 4 * 1024 * 1024;
/// Most flags (system flags and keywords) kept per message. A solicited response
/// with more is truncated; an unsolicited one is dropped.
pub(crate) const MAX_KEYWORDS: usize = 100;
/// Longest flag or keyword kept, in bytes. Longer ones are dropped.
pub(crate) const MAX_KEYWORD_LEN: usize = 256;
/// Most folders one `LIST` may return.
pub(crate) const MAX_FOLDERS: usize = crate::store::MAX_FOLDERS;
/// Most UIDs one `UID SEARCH` may return.
pub(crate) const MAX_SEARCH_RESULTS: usize = 5_000_000;

/// Parses a sequence set we sent (`1:5,7,9:*`); `*` stands for the largest UID.
pub(crate) fn parse_uid_set(set: &str) -> Vec<RangeInclusive<u32>> {
    let number = |s: &str| {
        if s == "*" {
            Some(u32::MAX)
        } else {
            s.parse::<u32>().ok()
        }
    };
    set.split(',')
        .filter_map(|part| match part.split_once(':') {
            Some((a, b)) => {
                let (a, b) = (number(a)?, number(b)?);
                Some(a.min(b)..=a.max(b))
            }
            None => number(part).map(|n| n..=n),
        })
        .collect()
}

/// Whether `uid` lies in one of `ranges`.
pub(crate) fn in_ranges(ranges: &[RangeInclusive<u32>], uid: u32) -> bool {
    ranges.iter().any(|r| r.contains(&uid))
}

fn too_many_results() -> Error {
    Error::protocol("the server returned too many SEARCH results")
}

/// Whether a failed `LOGIN`/`AUTHENTICATE` completion means "wrong user name or
/// password": `NO` with no response code, `NO [AUTHENTICATIONFAILED]` (RFC 5530), or
/// `NO [ALERT]` (a notice for the user that some servers send instead of a code).
/// Every other code (`UNAVAILABLE`, `SERVERBUG`, `CONTACTADMIN`, `EXPIRED`, …) and
/// `BAD` mean the server could not check the password: a temporary or server-side
/// problem, which must not delete stored passwords or count as a wrong guess.
pub(crate) fn login_rejected(status: TaggedStatus, code: Option<&str>) -> bool {
    status == TaggedStatus::No && matches!(code, None | Some("AUTHENTICATIONFAILED" | "ALERT"))
}

/// Whether a failed `LOGIN`/`AUTHENTICATE` completion says plainly that the
/// credentials are wrong: `NO [AUTHENTICATIONFAILED]` (RFC 5530) only
/// ([`Error::CredentialsRefused`]). A bare `NO` or `NO [ALERT]` is still a
/// refusal ([`login_rejected`]) but does not say why: it may be a locked or
/// disabled mailbox, so the desktop app records "Password Needed" without
/// removing the saved password.
pub(crate) fn credentials_refused(status: TaggedStatus, code: Option<&str>) -> bool {
    status == TaggedStatus::No && code == Some("AUTHENTICATIONFAILED")
}

/// Where [`parse_search`] puts the UIDs it reads.
trait SearchSink {
    /// One UID.
    fn uid(&mut self, uid: u32) -> Result<()>;
    /// The UIDs `a` to `b`, `a <= b`.
    fn range(&mut self, a: u32, b: u32) -> Result<()>;
}

/// Every UID, at most [`MAX_SEARCH_RESULTS`].
impl SearchSink for Vec<u32> {
    fn uid(&mut self, uid: u32) -> Result<()> {
        self.push(uid);
        if self.len() > MAX_SEARCH_RESULTS {
            return Err(too_many_results());
        }
        Ok(())
    }

    fn range(&mut self, a: u32, b: u32) -> Result<()> {
        let count = usize::try_from(b - a)
            .unwrap_or(usize::MAX)
            .saturating_add(1);
        if self.len().saturating_add(count) > MAX_SEARCH_RESULTS {
            return Err(too_many_results());
        }
        self.extend(a..=b);
        Ok(())
    }
}

/// Only the newest UIDs and the count ([`crate::imap::search::Newest`]).
impl SearchSink for Newest {
    fn uid(&mut self, uid: u32) -> Result<()> {
        Newest::uid(self, uid);
        Ok(())
    }

    fn range(&mut self, a: u32, b: u32) -> Result<()> {
        Newest::range(self, a, b);
        Ok(())
    }
}

/// Parses an untagged `SEARCH` or `ESEARCH` response that `imap-proto` rejected:
/// `* SEARCH 2 5 (MODSEQ 917)` (CONDSTORE) and `* ESEARCH (TAG "W3") UID ALL 1:3,7`
/// (RFC 4731). Returns `Ok(false)` if `raw` is not a search response.
fn parse_search(raw: &[u8], out: &mut impl SearchSink) -> Result<bool> {
    let bad = || Error::protocol("could not parse a SEARCH response from the server");
    let text = String::from_utf8_lossy(raw);
    let Some(rest) = text.trim_end().strip_prefix("* ") else {
        return Ok(false);
    };
    let (word, rest) = rest.split_once(' ').unwrap_or((rest, ""));
    if word.eq_ignore_ascii_case("SEARCH") {
        let mut tokens = rest.split_whitespace();
        while let Some(token) = tokens.next() {
            if token.eq_ignore_ascii_case("(MODSEQ") {
                let modseq = tokens
                    .next()
                    .and_then(|t| t.strip_suffix(')'))
                    .ok_or_else(bad)?;
                modseq.parse::<u64>().map_err(|_| bad())?;
                if tokens.next().is_some() {
                    return Err(bad());
                }
                break;
            }
            out.uid(token.parse().map_err(|_| bad())?)?;
        }
        return Ok(true);
    }
    if !word.eq_ignore_ascii_case("ESEARCH") {
        return Ok(false);
    }
    let mut rest = rest.trim_start();
    if rest.starts_with('(') {
        // Search correlator `(TAG "...")`.
        let end = rest.find(')').ok_or_else(bad)?;
        rest = rest[end + 1..].trim_start();
    }
    let mut tokens = rest.split_whitespace();
    if !tokens.next().is_some_and(|t| t.eq_ignore_ascii_case("UID")) {
        // Sequence numbers, not UIDs: useless for a UID SEARCH.
        return Err(bad());
    }
    while let Some(name) = tokens.next() {
        let value = tokens.next().ok_or_else(bad)?;
        if !name.eq_ignore_ascii_case("ALL") {
            // MIN, MAX, COUNT, MODSEQ: not requested, not needed.
            continue;
        }
        for part in value.split(',') {
            let (a, b) = part.split_once(':').unwrap_or((part, part));
            let a: u32 = a.parse().map_err(|_| bad())?;
            let b: u32 = b.parse().map_err(|_| bad())?;
            out.range(a.min(b), a.max(b))?;
        }
    }
    Ok(true)
}

impl Session {
    /// Keeps `permit` (a share of the connection limits) until the session ends.
    pub fn hold(&mut self, permit: ConnectionPermit) {
        self.permit = Some(permit);
    }

    /// Marks this connection's changing commands (`UID STORE`, `UID MOVE`,
    /// `UID COPY`, `UID EXPUNGE`) in `activity`, before and after each.
    pub fn mark_changes_in(&mut self, activity: Arc<Activity>) {
        self.activity = Some(activity);
    }

    fn set_caps(&mut self, caps: Vec<String>) {
        self.caps = caps.into_iter().collect();
    }

    /// Whether the server announced a capability (upper-case name).
    pub fn has(&self, cap: &str) -> bool {
        self.caps.contains(cap)
    }

    pub fn qresync_enabled(&self) -> bool {
        self.qresync_enabled
    }

    /// Whether `CONDSTORE` can be used.
    pub fn condstore(&self) -> bool {
        self.has("CONDSTORE") || self.has("QRESYNC")
    }

    fn literal_plus(&self) -> bool {
        self.has("LITERAL+")
    }

    /// Takes the unsolicited changes collected so far.
    pub fn take_unsolicited(&mut self) -> Unsolicited {
        std::mem::take(&mut self.unsolicited)
    }

    fn record_unsolicited(selected: bool, unsolicited: &mut Unsolicited, response: &Response<'_>) {
        if !selected {
            return;
        }
        match response {
            Response::Expunge(_) => unsolicited.expunged = true,
            Response::Vanished { uids, .. } => {
                for range in uids {
                    if unsolicited.vanished.len() >= MAX_VANISHED_RANGES {
                        // Too many to track: compare UID lists instead.
                        unsolicited.expunged = true;
                        break;
                    }
                    unsolicited.vanished.push(range.clone());
                }
            }
            Response::MailboxData(MailboxDatum::Exists(n)) => unsolicited.exists = Some(*n),
            Response::Fetch(_, attrs) => Self::record_unsolicited_flags(unsolicited, attrs),
            _ => {}
        }
    }

    /// Keeps the flags of an unsolicited `FETCH`, within the budgets. Anything that
    /// does not fit is dropped and marks the flags for a full resync.
    fn record_unsolicited_flags(unsolicited: &mut Unsolicited, attrs: &[AttributeValue<'_>]) {
        // A response with several UIDs is ambiguous: ignore it entirely.
        let Ok(Some(uid)) = single_uid(attrs) else {
            return;
        };
        let Some(flags) = attrs.iter().find_map(|a| match a {
            AttributeValue::Flags(flags) => Some(flags),
            _ => None,
        }) else {
            return;
        };
        let cost = flags.iter().map(|f| f.len() + 1).sum::<usize>() + 16;
        if flags.len() > MAX_KEYWORDS
            || flags.iter().any(|f| f.len() > MAX_KEYWORD_LEN)
            || unsolicited.flag_updates.len() >= MAX_UNSOLICITED_FLAG_UPDATES
            || unsolicited.flag_bytes.saturating_add(cost) > MAX_UNSOLICITED_FLAG_BYTES
        {
            unsolicited.flags_dropped = true;
            return;
        }
        unsolicited.flag_bytes += cost;
        unsolicited.flag_updates.push(Fetched {
            uid,
            flags: Some(flags.iter().map(std::string::ToString::to_string).collect()),
            modseq: attrs.iter().find_map(|a| match a {
                AttributeValue::ModSeq(m) => Some(*m),
                _ => None,
            }),
            ..Fetched::default()
        });
    }

    /// Runs a command, routing unsolicited mailbox changes to [`Self::take_unsolicited`]
    /// and everything else to `handler`.
    async fn run<F>(&mut self, command: &Command, mut handler: F) -> Result<Tagged>
    where
        F: FnMut(Untagged<'_>),
    {
        let literal_plus = self.literal_plus();
        let selected = self.selected;
        let unsolicited = &mut self.unsolicited;
        self.conn
            .run(command, literal_plus, &[], |u| {
                if let Untagged::Parsed(r) = &u {
                    Self::record_unsolicited(selected, unsolicited, r);
                }
                handler(u);
            })
            .await
    }

    async fn refresh_capabilities(&mut self) -> Result<()> {
        let mut caps = None;
        self.run(&Command::new("CAPABILITY"), |u| {
            if let Untagged::Parsed(Response::Capabilities(c)) = u {
                caps = Some(capability_strings(&c));
            }
        })
        .await?
        .ok_or_fail("CAPABILITY")?;
        self.set_caps(caps.ok_or_else(|| Error::protocol("no CAPABILITY response"))?);
        Ok(())
    }

    /// Authenticates with `AUTHENTICATE PLAIN` when offered, else `LOGIN`.
    pub async fn login(&mut self, user: &str, password: &Secret) -> Result<()> {
        let done = if self.has("AUTH=PLAIN") {
            let pass = password.expose();
            let mut payload: Zeroizing<Vec<u8>> =
                Zeroizing::new(Vec::with_capacity(user.len() + pass.len() + 2));
            payload.push(0);
            payload.extend_from_slice(user.as_bytes());
            payload.push(0);
            payload.extend_from_slice(pass.as_bytes());
            let encoded: Zeroizing<String> =
                Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(&*payload));
            if self.has("SASL-IR") {
                let cmd = Command::new("AUTHENTICATE PLAIN ").text(&encoded);
                self.conn.run(&cmd, false, &[], |_| {}).await?
            } else {
                let cmd = Command::new("AUTHENTICATE PLAIN");
                self.conn
                    .run(&cmd, false, &[encoded.as_bytes()], |_| {})
                    .await?
            }
        } else if self.has("LOGINDISABLED") {
            // A server configuration problem, not a wrong password.
            return Err(Error::AuthUnavailable(
                "the server disabled LOGIN and offers no supported mechanism (AUTH=PLAIN)".into(),
            ));
        } else {
            let cmd = Command::new("LOGIN ")
                .astring(user)
                .text(" ")
                .astring(password.expose());
            let literal_plus = self.literal_plus();
            self.conn.run(&cmd, literal_plus, &[], |_| {}).await?
        };
        if done.status != TaggedStatus::Ok {
            let text = if done.text.is_empty() {
                "rejected by the server".to_owned()
            } else {
                done.text
            };
            return Err(if login_rejected(done.status, done.code.as_deref()) {
                if credentials_refused(done.status, done.code.as_deref()) {
                    Error::CredentialsRefused(text)
                } else {
                    Error::AuthenticationFailed(text)
                }
            } else {
                Error::AuthUnavailable(text)
            });
        }
        match done.capabilities {
            Some(caps) => self.set_caps(caps),
            None => self.refresh_capabilities().await?,
        }
        Ok(())
    }

    /// Enables QRESYNC if the server offers it. Returns whether it is enabled.
    pub async fn enable_qresync(&mut self) -> Result<bool> {
        if !(self.has("QRESYNC") && self.has("ENABLE")) {
            return Ok(false);
        }
        let mut enabled = false;
        let done = self
            .run(&Command::new("ENABLE QRESYNC"), |u| match u {
                // imap-proto reports `* ENABLED ...` as a capability list.
                Untagged::Parsed(Response::Capabilities(caps)) => {
                    if capability_strings(&caps).iter().any(|c| c == "QRESYNC") {
                        enabled = true;
                    }
                }
                Untagged::Raw(raw) => {
                    let text = String::from_utf8_lossy(raw).to_ascii_uppercase();
                    if text.starts_with("* ENABLED")
                        && text.split_whitespace().any(|w| w == "QRESYNC")
                    {
                        enabled = true;
                    }
                }
                Untagged::Parsed(_) => {}
            })
            .await?;
        self.qresync_enabled = done.status == TaggedStatus::Ok && enabled;
        Ok(self.qresync_enabled)
    }

    /// Lists all mailboxes, with special-use roles.
    pub async fn list(&mut self) -> Result<Vec<RemoteFolder>> {
        let cmd = if self.has("SPECIAL-USE") {
            Command::new("LIST \"\" \"*\" RETURN (SPECIAL-USE)")
        } else {
            Command::new("LIST \"\" \"*\"")
        };
        // `LIST` responses are kept raw: whether a name came as a quoted string
        // (with escapes) or as a literal (verbatim) shows only there.
        let mut listed = 0usize;
        let mut too_many = false;
        let literal_plus = self.literal_plus();
        let selected = self.selected;
        let unsolicited = &mut self.unsolicited;
        let (done, kept) = self
            .conn
            .run_keeping(
                &cmd,
                literal_plus,
                |raw| {
                    if !is_list_response(raw) {
                        return false;
                    }
                    listed += 1;
                    if listed > MAX_FOLDERS {
                        too_many = true;
                        return false;
                    }
                    true
                },
                |u| {
                    if let Untagged::Parsed(r) = &u {
                        Self::record_unsolicited(selected, unsolicited, r);
                    }
                },
            )
            .await?;
        done.ok_or_fail("LIST")?;
        if too_many {
            return Err(too_many_folders());
        }
        let mut folders: Vec<RemoteFolder> =
            kept.iter().filter_map(|raw| list_folder(raw)).collect();
        assign_fallback_roles(&mut folders, self.has("SPECIAL-USE"));
        Ok(folders)
    }

    /// `UID FETCH <uid> (UID BODY.PEEK[])`: the complete message, at most
    /// `max_size` bytes (a larger one fails the command). `None` if the server
    /// returned no body for that UID.
    ///
    /// The response is kept whole and the body is cut out of it in place, so the
    /// message is held in memory once, not twice.
    pub async fn fetch_full_body(&mut self, uid: u32, max_size: usize) -> Result<Option<Vec<u8>>> {
        let cmd = Command::new("UID FETCH ")
            .text(&uid.to_string())
            .text(" (UID BODY.PEEK[])");
        let literal_plus = self.literal_plus();
        let selected = self.selected;
        let unsolicited = &mut self.unsolicited;
        let mut ambiguous = false;
        self.conn.set_limits(Limits::full_body(max_size));
        let result = self
            .conn
            .run_keeping(
                &cmd,
                literal_plus,
                |raw| {
                    if !is_fetch_response(raw) {
                        return false;
                    }
                    if let Ok(found) = top_level_uid(raw) {
                        found == Some(uid)
                    } else {
                        ambiguous = true;
                        false
                    }
                },
                |u| {
                    if let Untagged::Parsed(r) = &u {
                        Self::record_unsolicited(selected, unsolicited, r);
                    }
                },
            )
            .await;
        self.conn.set_limits(Limits::DEFAULT);
        let (done, kept) = result?;
        done.ok_or_fail("UID FETCH")?;
        if ambiguous {
            return Err(duplicate_uid());
        }
        let mut kept = kept.into_iter();
        let Some(raw) = kept.next() else {
            return Ok(None);
        };
        if kept.next().is_some() {
            return Err(Error::protocol("the server sent the message body twice"));
        }
        body_from_response(raw, uid)
    }

    /// Selects a mailbox (read-write), with `CONDSTORE` when available.
    pub async fn select(&mut self, path: &str) -> Result<Selected> {
        self.open_mailbox("SELECT", path).await
    }

    /// Opens a mailbox read-only (`EXAMINE`), with `CONDSTORE` when available.
    pub async fn examine(&mut self, path: &str) -> Result<Selected> {
        self.open_mailbox("EXAMINE", path).await
    }

    async fn open_mailbox(&mut self, verb: &'static str, path: &str) -> Result<Selected> {
        let mut cmd = Command::new(verb).text(" ").astring(path);
        if self.condstore() {
            cmd = cmd.text(" (CONDSTORE)");
        }
        // A failed SELECT leaves no mailbox selected.
        self.selected = false;
        self.unsolicited = Unsolicited::default();
        let mut selected = Selected::default();
        let mut permanent_flags = false;
        self.keyword_rules = None;
        let mut keyword_rules = crate::tags::KeywordRules {
            read_only: false,
            any_new: true,
            keywords: Vec::new(),
        };
        let done = self
            .run(&cmd, |u| match u {
                Untagged::Parsed(Response::MailboxData(MailboxDatum::Exists(n))) => {
                    selected.exists = n;
                }
                Untagged::Parsed(Response::Data {
                    status: Status::Ok,
                    outcome,
                }) => match outcome.code {
                    Some(ResponseCode::UidValidity(v)) => selected.uidvalidity = Some(v),
                    Some(ResponseCode::UidNext(v)) => selected.uidnext = Some(v),
                    Some(ResponseCode::HighestModSeq(v)) => selected.highestmodseq = Some(v),
                    Some(ResponseCode::PermanentFlags(flags)) => {
                        let has = |name: &str| flags.iter().any(|f| f.eq_ignore_ascii_case(name));
                        selected.junk_keywords = has("\\*") || (has("$Junk") && has("$NotJunk"));
                        selected.forwarded_keyword = has("\\*") || has("$Forwarded");
                        selected.answered_flag = has("\\Answered");
                        keyword_rules = permanent_keyword_rules(&flags);
                        permanent_flags = true;
                    }
                    _ => {
                        if outcome
                            .information
                            .as_deref()
                            .is_some_and(|i| i.to_ascii_uppercase().starts_with("[NOMODSEQ]"))
                        {
                            selected.nomodseq = true;
                        }
                    }
                },
                _ => {}
            })
            .await?;
        selected.read_only = verb == "EXAMINE" || done.code.as_deref() == Some("READ-ONLY");
        done.ok_or_fail(verb)?;
        if !permanent_flags {
            // RFC 3501 section 7.1: without PERMANENTFLAGS, all flags can be
            // changed permanently.
            selected.junk_keywords = true;
            selected.forwarded_keyword = true;
            selected.answered_flag = true;
        }
        // Changes reported during SELECT are already reflected in the new state.
        self.unsolicited = Unsolicited::default();
        self.selected = true;
        // Only a read-write open says what the folder allows: `EXAMINE` is
        // always read-only and its `PERMANENTFLAGS` is empty by definition.
        if verb == "SELECT" {
            keyword_rules.read_only = selected.read_only;
            self.keyword_rules = Some(keyword_rules);
        }
        if selected.nomodseq {
            selected.highestmodseq = None;
        }
        Ok(selected)
    }

    /// `UID SEARCH <criteria>`; returns matching UIDs, ascending.
    ///
    /// Fails if any `SEARCH`/`ESEARCH` response cannot be parsed: a partial result
    /// would make the sync skip new mail or treat existing mail as deleted.
    pub async fn uid_search(&mut self, criteria: &str) -> Result<Vec<u32>> {
        let mut uids = Vec::new();
        let mut error = None;
        self.run(&Command::new("UID SEARCH ").text(criteria), |u| match u {
            Untagged::Parsed(Response::MailboxData(MailboxDatum::Search(found))) => {
                if uids.len().saturating_add(found.len()) > MAX_SEARCH_RESULTS {
                    error.get_or_insert_with(too_many_results);
                } else {
                    uids.extend(found);
                }
            }
            Untagged::Raw(raw) => {
                if let Err(e) = parse_search(raw, &mut uids) {
                    error.get_or_insert(e);
                }
            }
            Untagged::Parsed(_) => {}
        })
        .await?
        .ok_or_fail("UID SEARCH")?;
        if let Some(e) = error {
            return Err(e);
        }
        uids.sort_unstable();
        uids.dedup();
        Ok(uids)
    }

    /// Runs `program` in the selected mailbox (`UID SEARCH`, with
    /// `RETURN (ALL)` only when the server lists `ESEARCH`) and keeps only the
    /// newest `keep` UIDs and the number that matched
    /// ([`crate::imap::search`]). A refusal is an answer, not an error:
    /// `NO [BADCHARSET]` (also when the server refuses the literal before
    /// it is sent) is [`SearchAnswer::BadCharset`], any other `NO` / `BAD`
    /// [`SearchAnswer::Refused`] with its code only. Fails if a `SEARCH` /
    /// `ESEARCH` response cannot be parsed (after the completion was read,
    /// so the session stays usable) or the connection fails.
    pub async fn search_newest(
        &mut self,
        program: &SearchProgram,
        keep: usize,
    ) -> Result<SearchAnswer> {
        let cmd = program.command(self.has("ESEARCH"));
        let mut newest = Newest::new(keep);
        let mut error = None;
        let result = self
            .run(&cmd, |u| match u {
                Untagged::Parsed(Response::MailboxData(MailboxDatum::Search(found))) => {
                    for uid in found {
                        newest.uid(uid);
                    }
                }
                Untagged::Raw(raw) => {
                    if let Err(e) = parse_search(raw, &mut newest) {
                        error.get_or_insert(e);
                    }
                }
                Untagged::Parsed(_) => {}
            })
            .await;
        let refused = |code: Option<String>| {
            if code.as_deref() == Some("BADCHARSET") {
                SearchAnswer::BadCharset
            } else {
                SearchAnswer::Refused { code }
            }
        };
        let done = match result {
            Ok(done) => done,
            // The server refused the literal before it was sent: the command
            // is over (its completion was read).
            Err(Error::CommandFailed {
                command: "literal",
                code,
                ..
            }) => return Ok(refused(code)),
            Err(e) => return Err(e),
        };
        if done.status != TaggedStatus::Ok {
            return Ok(refused(done.code));
        }
        if let Some(e) = error {
            return Err(e);
        }
        let (newest, matched) = newest.finish();
        Ok(SearchAnswer::Found { newest, matched })
    }

    /// Which of `uids` (ascending, no duplicates) are still in the selected
    /// mailbox: `UID SEARCH UID <set>`, split like the changing commands. Only
    /// UIDs that were asked about are returned.
    pub async fn present(&mut self, uids: &[u32]) -> Result<std::collections::BTreeSet<u32>> {
        let mut out = std::collections::BTreeSet::new();
        for batch in uid_batches(uids, MAX_UID_SET_LEN) {
            let asked = parse_uid_set(&uid_set(batch));
            let found = self
                .uid_search(&format!("UID {}", checked_set(batch)?))
                .await?;
            out.extend(found.into_iter().filter(|u| in_ranges(&asked, *u)));
        }
        Ok(out)
    }

    /// `UID FETCH <set> (<items>) [(<modifiers>)]`. `VANISHED` and `EXPUNGE`
    /// responses are collected in [`Self::take_unsolicited`].
    ///
    /// Only responses for UIDs in `set` are returned; `FETCH` responses for other
    /// UIDs count as unsolicited flag updates (their other data is dropped). Fails if
    /// any `FETCH` response cannot be parsed.
    pub async fn uid_fetch(
        &mut self,
        set: &str,
        items: &str,
        modifiers: Option<&str>,
    ) -> Result<Vec<Fetched>> {
        let (fetched, too_deep) = self.uid_fetch_partial(set, items, modifiers).await?;
        if !too_deep.is_empty() {
            return Err(Error::protocol(format!(
                "could not parse {} FETCH response(s) from the server: nested too deeply",
                too_deep.len()
            )));
        }
        Ok(fetched)
    }

    /// Like [`Self::uid_fetch`], but responses for requested UIDs that are nested too
    /// deeply to parse (see [`MAX_NESTING`]) are returned as a list of UIDs instead of
    /// failing the command, so the caller can fetch those messages again with fewer
    /// items.
    pub async fn uid_fetch_partial(
        &mut self,
        set: &str,
        items: &str,
        modifiers: Option<&str>,
    ) -> Result<(Vec<Fetched>, Vec<u32>)> {
        let mut cmd = Command::new("UID FETCH ")
            .text(set)
            .text(" (")
            .text(items)
            .text(")");
        if let Some(m) = modifiers {
            cmd = cmd.text(" (").text(m).text(")");
        }
        let requested = parse_uid_set(set);
        let mut out = Vec::new();
        let mut too_deep = Vec::new();
        let mut unparsed = 0usize;
        let mut ambiguous = false;
        let literal_plus = self.literal_plus();
        let selected = self.selected;
        let unsolicited = &mut self.unsolicited;
        // A full body is fetched with `fetch_full_body`; everything else gets the
        // tight limits.
        self.conn.set_limits(Limits::DEFAULT);
        self.conn
            .run(&cmd, literal_plus, &[], |u| match &u {
                Untagged::Parsed(r @ Response::Fetch(_, attrs)) => match single_uid(attrs) {
                    Ok(Some(uid)) if in_ranges(&requested, uid) => {
                        out.push(fetched_from_attrs(attrs, uid));
                    }
                    Ok(_) => Self::record_unsolicited(selected, unsolicited, r),
                    Err(_) => ambiguous = true,
                },
                Untagged::Parsed(r) => Self::record_unsolicited(selected, unsolicited, r),
                Untagged::Raw(raw) => {
                    if is_fetch_response(raw) {
                        match top_level_uid(raw) {
                            Ok(Some(uid))
                                if in_ranges(&requested, uid)
                                    && exceeds_nesting(raw, MAX_NESTING) =>
                            {
                                too_deep.push(uid);
                            }
                            Err(_) => ambiguous = true,
                            _ => unparsed += 1,
                        }
                    }
                }
            })
            .await?
            .ok_or_fail("UID FETCH")?;
        // One forged response could otherwise pass the filter under one UID and be
        // stored under another.
        if ambiguous {
            return Err(duplicate_uid());
        }
        // Never drop messages silently: the sync must not advance past them.
        if unparsed > 0 {
            return Err(Error::protocol(format!(
                "could not parse {unparsed} FETCH response(s) from the server"
            )));
        }
        Ok((out, too_deep))
    }

    /// `APPEND <path> (<flags>) <message>`: stores a complete message in a mailbox.
    /// `flags` is a space-separated list of flag atoms such as `\Seen`.
    pub async fn append(&mut self, path: &str, flags: &str, message: &[u8]) -> Result<()> {
        let cmd = Command::new("APPEND ")
            .astring(path)
            .text(" (")
            .text(flags)
            .text(") ")
            .literal(message);
        self.run(&cmd, |_| {}).await?.ok_or_fail("APPEND")?;
        Ok(())
    }

    /// `APPEND <path> (\Draft \Seen) <message>` for a saved draft. Returns the
    /// completion (not yet checked: a full mailbox is told apart by its code)
    /// and the new copy's `(uidvalidity, uid)` when the server reports it
    /// (`APPENDUID`, UIDPLUS).
    pub async fn append_draft(&mut self, path: &str, message: &[u8]) -> Result<Tagged> {
        let cmd = Command::new("APPEND ")
            .astring(path)
            .text(" (\\Draft \\Seen) ")
            .literal(message);
        self.run(&cmd, |_| {}).await
    }

    /// `APPEND <path> (\Seen) <message>`: a sent message kept back for Save
    /// To Sent. Returns the completion, not yet checked (a full mailbox is
    /// told apart by its code).
    pub async fn append_sent(&mut self, path: &str, message: &[u8]) -> Result<Tagged> {
        let cmd = Command::new("APPEND ")
            .astring(path)
            .text(" (\\Seen) ")
            .literal(message);
        self.run(&cmd, |_| {}).await
    }

    /// The UIDs in the selected mailbox whose `Message-ID` header holds
    /// `message_id` (without angle brackets; `UID SEARCH HEADER`, which
    /// matches a substring: the caller checks each found message exactly with
    /// [`Self::draft_marks`]). Only a value of letters, digits and
    /// `. _ - + = @ $ %` is searched for (WeMailIt's own Message-IDs are);
    /// any other is an error.
    pub async fn search_message_id(&mut self, message_id: &str) -> Result<Vec<u32>> {
        let plain = !message_id.is_empty()
            && message_id.len() <= 250
            && message_id.bytes().all(|b| {
                b.is_ascii_alphanumeric()
                    || matches!(b, b'.' | b'_' | b'-' | b'+' | b'=' | b'@' | b'$' | b'%')
            });
        if !plain {
            return Err(Error::Internal(
                "a Message-ID that cannot be searched for plainly".into(),
            ));
        }
        self.uid_search(&format!("HEADER Message-ID \"{message_id}\""))
            .await
    }

    /// `UID REPLACE <uid> <path> (\Draft \Seen) <message>` (RFC 8508) in the
    /// selected mailbox: stores the new copy and removes exactly the message
    /// `uid` in one step. Returns the completion (not yet checked) and, in
    /// `append_uid`, the new copy's `(uidvalidity, uid)` from an `APPENDUID`
    /// code on the completion or an untagged `OK`.
    pub async fn uid_replace(&mut self, uid: u32, path: &str, message: &[u8]) -> Result<Tagged> {
        let set = checked_set(&[uid])?;
        let cmd = Command::new("UID REPLACE ")
            .text(&set)
            .text(" ")
            .astring(path)
            .text(" (\\Draft \\Seen) ")
            .literal(message);
        let mut untagged = None;
        let mut done = self
            .run(&cmd, |u| {
                if let Untagged::Parsed(Response::Data {
                    status: Status::Ok,
                    outcome,
                }) = u
                {
                    if let Some(code) = outcome.code.as_ref().and_then(append_uid_of) {
                        untagged = Some(code);
                    }
                }
            })
            .await?;
        done.append_uid = done.append_uid.or(untagged);
        Ok(done)
    }

    /// `CREATE <path>`, with `(USE (\Drafts))` when the server offers
    /// CREATE-SPECIAL-USE (RFC 6154) and `drafts` is set.
    pub async fn create_mailbox(&mut self, path: &str, drafts: bool) -> Result<Tagged> {
        let mut cmd = Command::new("CREATE ").astring(path);
        if drafts && self.has("CREATE-SPECIAL-USE") {
            cmd = cmd.text(" (USE (\\Drafts))");
        }
        self.run(&cmd, |_| {}).await
    }

    /// The UIDs in the selected mailbox whose `X-WeMailIt-Draft-Id` header holds
    /// `draft_id` (`UID SEARCH HEADER`, which matches a substring: the caller
    /// checks each found message's header exactly with [`Self::draft_marks`]).
    /// `draft_id` is checked to be 32 lowercase hex digits, so it goes out as a
    /// plain quoted string.
    pub async fn search_draft_id(&mut self, draft_id: &str) -> Result<Vec<u32>> {
        if !is_draft_id(draft_id) {
            return Err(Error::Internal(
                "a draft id that is not 32 hex digits".into(),
            ));
        }
        self.uid_search(&format!("HEADER X-WeMailIt-Draft-Id \"{draft_id}\""))
            .await
    }

    /// The WeMailIt draft headers of `uids` (ascending, no duplicates) in the
    /// selected mailbox, read with `BODY.PEEK` (nothing is marked read): one
    /// entry per UID the server still has. See [`DraftMarks`].
    pub async fn draft_marks(&mut self, uids: &[u32]) -> Result<Vec<(u32, DraftMarks)>> {
        let mut out = Vec::new();
        for batch in uid_batches(uids, MAX_UID_SET_LEN) {
            let set = checked_set(batch)?;
            let fetched = self
                .uid_fetch(
                    &set,
                    "UID FLAGS RFC822.SIZE BODY.PEEK[HEADER.FIELDS (X-WeMailIt-Draft-Id \
                     X-WeMailIt-Draft-Rev Message-ID)]",
                    None,
                )
                .await?;
            for f in fetched {
                let mut marks = DraftMarks::parse(f.header.as_deref().unwrap_or_default());
                marks.size = f.size.map(u64::from);
                marks.deleted = f
                    .flags
                    .as_ref()
                    .is_some_and(|flags| flags.iter().any(|g| g.eq_ignore_ascii_case("\\Deleted")));
                if !out.iter().any(|(uid, _)| *uid == f.uid) {
                    out.push((f.uid, marks));
                }
            }
        }
        out.sort_by_key(|(uid, _)| *uid);
        Ok(out)
    }

    /// `UID STORE <uids> +FLAGS/-FLAGS[.SILENT] (<flags>)` on the selected mailbox.
    /// The set is built from the numbers in `uids` (sorted, without 0) and the flags
    /// from [`StoreFlag`] atoms only. `+FLAGS`/`-FLAGS` change only the named flags,
    /// so a concurrent change of another flag by another client is never undone.
    pub async fn uid_store(
        &mut self,
        uids: &[u32],
        add: bool,
        flags: &[StoreFlag],
        silent: bool,
    ) -> Result<Changed> {
        let set = checked_set(uids)?;
        let atoms: Vec<&str> = flags.iter().map(|f| f.atom()).collect();
        let cmd = Command::new("UID STORE ")
            .text(&set)
            .text(if add { " +FLAGS" } else { " -FLAGS" })
            .text(if silent { ".SILENT (" } else { " (" })
            .text(&atoms.join(" "))
            .text(")");
        self.run_changing(&cmd, &set).await
    }

    /// What the selected mailbox's `PERMANENTFLAGS` says about keywords;
    /// `None` when no mailbox is selected.
    pub(crate) fn keyword_rules(&self) -> Option<&crate::tags::KeywordRules> {
        self.keyword_rules.as_ref().filter(|_| self.selected)
    }

    /// `UID STORE <uids> +FLAGS/-FLAGS[.SILENT] (<keyword>)` for one tag
    /// keyword (D22): the keyword is a checked [`crate::tags::Keyword`],
    /// never caller text. Otherwise as [`Self::uid_store`].
    pub async fn uid_store_keyword(
        &mut self,
        uids: &[u32],
        add: bool,
        keyword: &crate::tags::Keyword,
        silent: bool,
    ) -> Result<Changed> {
        let set = checked_set(uids)?;
        // Checked again here: nothing but a keyword atom joins the command.
        let atom = crate::tags::Keyword::new(keyword.as_str())
            .map_err(|e| Error::protocol(format!("refused to send a keyword: {e}")))?;
        let cmd = Command::new("UID STORE ")
            .text(&set)
            .text(if add { " +FLAGS" } else { " -FLAGS" })
            .text(if silent { ".SILENT (" } else { " (" })
            .text(atom.as_str())
            .text(")");
        self.run_changing(&cmd, &set).await
    }

    /// `UID MOVE <uids> <mailbox>` (RFC 6851).
    pub async fn uid_move(&mut self, uids: &[u32], target: &str) -> Result<Changed> {
        let set = checked_set(uids)?;
        let cmd = Command::new("UID MOVE ")
            .text(&set)
            .text(" ")
            .astring(target);
        self.run_changing(&cmd, &set).await
    }

    /// `UID COPY <uids> <mailbox>`.
    pub async fn uid_copy(&mut self, uids: &[u32], target: &str) -> Result<Changed> {
        let set = checked_set(uids)?;
        let cmd = Command::new("UID COPY ")
            .text(&set)
            .text(" ")
            .astring(target);
        self.run_changing(&cmd, &set).await
    }

    /// `UID EXPUNGE <uids>` (UIDPLUS): removes only these messages, never other
    /// messages another client marked `\Deleted`. There is deliberately no plain
    /// `EXPUNGE`.
    pub async fn uid_expunge(&mut self, uids: &[u32]) -> Result<Changed> {
        let set = checked_set(uids)?;
        let cmd = Command::new("UID EXPUNGE ").text(&set);
        self.run_changing(&cmd, &set).await
    }

    /// Runs a changing command: `FETCH` responses for UIDs in `set` are returned,
    /// a `COPYUID` code is kept, everything else is recorded as unsolicited.
    async fn run_changing(&mut self, cmd: &Command, set: &str) -> Result<Changed> {
        let requested = parse_uid_set(set);
        let mut fetched = Vec::new();
        let mut copy_uid = None;
        let mut ambiguous = false;
        let literal_plus = self.literal_plus();
        let selected = self.selected;
        let unsolicited = &mut self.unsolicited;
        self.conn.set_limits(Limits::DEFAULT);
        // Marked before (a watcher may hear of it before this connection
        // has the completion) and after.
        if let Some(activity) = &self.activity {
            activity.note();
        }
        let done = self
            .conn
            .run(cmd, literal_plus, &[], |u| match &u {
                Untagged::Parsed(r @ Response::Fetch(_, attrs)) => match single_uid(attrs) {
                    Ok(Some(uid)) if in_ranges(&requested, uid) => {
                        fetched.push(fetched_from_attrs(attrs, uid));
                    }
                    Ok(_) => Self::record_unsolicited(selected, unsolicited, r),
                    Err(_) => ambiguous = true,
                },
                Untagged::Parsed(Response::Data {
                    status: Status::Ok,
                    outcome,
                }) => {
                    if let Some(code) = outcome.code.as_ref().and_then(CopyUid::from_code) {
                        copy_uid = Some(code);
                    }
                }
                Untagged::Parsed(r) => Self::record_unsolicited(selected, unsolicited, r),
                Untagged::Raw(_) => {}
            })
            .await;
        if let Some(activity) = &self.activity {
            activity.note();
        }
        let done = done?;
        if ambiguous {
            return Err(duplicate_uid());
        }
        let copy_uid = copy_uid.or_else(|| done.copy_uid.clone());
        Ok(Changed {
            done,
            fetched,
            copy_uid,
        })
    }

    /// Ends the session politely. Errors are ignored: the connection is closed anyway.
    /// A session still in `IDLE` (or whose connection is unusable) is only
    /// dropped: `LOGOUT` is no answer to an `IDLE`.
    pub async fn logout(mut self) {
        if self.idling.is_some() {
            return;
        }
        let _ = self.run(&Command::new("LOGOUT"), |_| {}).await;
    }

    /// Bounds the server's responses for a session that only watches
    /// ([`Limits::WATCH`]); for every following command.
    pub fn limit_for_watching(&mut self) {
        self.conn.set_limits(Limits::WATCH);
    }

    /// Whether the server accepted an `IDLE` on this connection (its `+`)
    /// at least once.
    pub fn has_idled(&self) -> bool {
        self.idled
    }

    /// `IDLE` (RFC 2177) on the selected mailbox: until `times.until` or
    /// `times.silence` without a line from the server (then `DONE`, waiting
    /// at most `times.done_wait` for its completion, and
    /// [`IdleEnd::Rearm`]), until the server ends it by itself with `OK`
    /// ([`IdleEnd::ServerEnded`]), or until `stop` completes
    /// ([`IdleEnd::Stopped`] with its output; the IDLE is then still on:
    /// end it with [`Self::end_idle`], or drop the session). `changed` is
    /// called for every change the server reports meanwhile (`EXISTS`,
    /// `EXPUNGE`, `VANISHED`, `FETCH`), also before its `+` and before the
    /// completion of `DONE`. `stop` is watched at every step: when it
    /// completes while the server has not yet accepted `IDLE` (at most
    /// `times.start_wait`), or in the middle of a response, the connection
    /// is marked unusable instead (the stream position is unknown) and
    /// [`IdleEnd::Stopped`] returned with no IDLE on. Sends nothing else: no
    /// command that could change the mailbox.
    ///
    /// # Errors
    ///
    /// The server refused `IDLE` or failed it, said `BYE`, closed the
    /// connection, sent too much, or did not accept `IDLE` or complete `DONE`
    /// in time: the session is not usable for more IDLE then.
    pub async fn idle<T>(
        &mut self,
        times: IdleTimes,
        stop: impl Future<Output = T>,
        changed: &mut (dyn FnMut() + Send),
    ) -> Result<IdleEnd<T>> {
        tokio::pin!(stop);
        let mut saw = false;
        let started = tokio::select! {
            biased;
            out = &mut stop => Err(out),
            result = self.conn.idle_start(times.start_wait, |u| saw |= Self::is_change(&u)) => Ok(result),
        };
        let tag = match started {
            Ok(result) => result?,
            Err(out) => {
                // Whether `IDLE` went out or its `+` was half read is not
                // known: nothing more on this connection.
                self.conn.mark_broken();
                return Ok(IdleEnd::Stopped(out));
            }
        };
        self.idled = true;
        self.idling = Some(tag.clone());
        if std::mem::take(&mut saw) {
            changed();
        }
        let mut heard = tokio::time::Instant::now();
        loop {
            let wake = times.until.min(heard + times.silence);
            let waited = tokio::select! {
                biased;
                out = &mut stop => Err(out),
                ready = self.conn.idle_wait(wake) => Ok(ready),
            };
            match waited {
                Err(out) => return Ok(IdleEnd::Stopped(out)),
                Ok(ready) => {
                    if !ready? {
                        self.end_idle(times.done_wait, changed).await?;
                        return Ok(IdleEnd::Rearm);
                    }
                }
            }
            // Something came: read it whole, unless the stop comes first.
            let read = tokio::select! {
                biased;
                raw = self.conn.read_response() => Ok(raw),
                out = &mut stop => Err(out),
            };
            let raw = match read {
                Ok(raw) => raw?,
                Err(out) => {
                    self.idling = None;
                    self.conn.mark_broken();
                    return Ok(IdleEnd::Stopped(out));
                }
            };
            heard = tokio::time::Instant::now();
            if let Some(done) = parse_tagged(&raw, &tag)? {
                // The server ended the IDLE by itself.
                self.idling = None;
                done.ok_or_fail("IDLE")?;
                return Ok(IdleEnd::ServerEnded);
            }
            match parse_response(&raw) {
                Some(Response::Data {
                    status: Status::Bye,
                    ..
                }) => {
                    self.idling = None;
                    self.conn.mark_broken();
                    return Err(Error::Io {
                        context: "watching the mailbox",
                        message: "the server closed the session".into(),
                    });
                }
                Some(response) => {
                    if Self::is_change(&Untagged::Parsed(response)) {
                        changed();
                    }
                }
                None => {}
            }
        }
    }

    /// Ends the `IDLE` that [`Self::idle`] left on ([`IdleEnd::Stopped`])
    /// with `DONE`, waiting at most `done_wait` for its completion; changes
    /// reported before it go to `changed`. Does nothing without one.
    ///
    /// # Errors
    ///
    /// The completion did not come in time, was not `OK`, or the connection
    /// failed: it is unusable then.
    pub async fn end_idle(
        &mut self,
        done_wait: Duration,
        changed: &mut (dyn FnMut() + Send),
    ) -> Result<()> {
        let Some(tag) = self.idling.take() else {
            return Ok(());
        };
        let mut saw = false;
        let done = tokio::time::timeout(
            done_wait,
            self.conn.idle_done(&tag, |u| saw |= Self::is_change(&u)),
        )
        .await;
        if saw {
            changed();
        }
        let Ok(done) = done else {
            self.conn.mark_broken();
            return Err(Error::Timeout("ending IDLE"));
        };
        done?.ok_or_fail("IDLE")?;
        Ok(())
    }

    /// Whether an untagged response reports a change of the selected mailbox.
    fn is_change(response: &Untagged<'_>) -> bool {
        matches!(
            response,
            Untagged::Parsed(
                Response::MailboxData(MailboxDatum::Exists(_))
                    | Response::Expunge(_)
                    | Response::Vanished { .. }
                    | Response::Fetch(..)
            )
        )
    }

    /// A session over `io` that is past the greeting, with capabilities
    /// `caps` (tests drive the other end).
    #[cfg(test)]
    pub(crate) fn over(io: Box<dyn Io>, caps: &[&str]) -> Self {
        let mut session = Self {
            conn: Connection::new(io, Duration::from_secs(60)),
            caps: HashSet::new(),
            qresync_enabled: false,
            selected: false,
            unsolicited: Unsolicited::default(),
            keyword_rules: None,
            permit: None,
            activity: None,
            idled: false,
            idling: None,
        };
        session.set_caps(caps.iter().map(|c| (*c).to_owned()).collect());
        session
    }
}

/// The times of one [`Session::idle`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct IdleTimes {
    /// When it is ended and started again at the latest.
    pub until: tokio::time::Instant,
    /// How long without a line from the server ends it and starts it again.
    pub silence: Duration,
    /// The longest wait for the server to accept `IDLE`.
    pub start_wait: Duration,
    /// The longest wait for the completion of `DONE`.
    pub done_wait: Duration,
}

/// How one [`Session::idle`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IdleEnd<T> {
    /// Its time was up, or the server was silent too long: ended with
    /// `DONE`, IDLE again (servers may drop an IDLE after 30 minutes, RFC
    /// 2177).
    Rearm,
    /// The server ended it by itself with `OK`: IDLE again.
    ServerEnded,
    /// The stop signal came, with what it said.
    Stopped(T),
}

/// Whether a raw untagged response is `* <number> FETCH ...`.
fn is_fetch_response(raw: &[u8]) -> bool {
    let Some(rest) = raw.strip_prefix(b"* ") else {
        return false;
    };
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    digits > 0
        && rest[digits..]
            .get(..7)
            .is_some_and(|w| w.eq_ignore_ascii_case(b" FETCH "))
}

fn remote_folder(
    raw_name: &str,
    delimiter: Option<&str>,
    attrs: &[NameAttribute<'_>],
) -> RemoteFolder {
    let mut role = None;
    let mut selectable = true;
    for attr in attrs {
        match attr {
            NameAttribute::NoSelect => selectable = false,
            NameAttribute::Extension(e) if e.eq_ignore_ascii_case("\\NonExistent") => {
                selectable = false;
            }
            NameAttribute::Sent => role = Some(FolderRole::Sent),
            NameAttribute::Drafts => role = Some(FolderRole::Drafts),
            NameAttribute::Trash => role = Some(FolderRole::Trash),
            NameAttribute::Junk => role = Some(FolderRole::Junk),
            NameAttribute::Archive => role = Some(FolderRole::Archive),
            NameAttribute::All => role = Some(FolderRole::All),
            NameAttribute::Flagged => role = Some(FolderRole::Flagged),
            _ => {}
        }
    }
    if raw_name.eq_ignore_ascii_case("INBOX") {
        role = Some(FolderRole::Inbox);
    }
    RemoteFolder {
        path: raw_name.to_owned(),
        // `&AAA-` decodes to U+0000 ([`crate::nul_text`]); the name is only shown.
        name: crate::nul_text::clean(utf7::decode(raw_name)),
        delimiter: delimiter.map(str::to_owned),
        role,
        selectable,
    }
}

/// Guesses roles from common folder names, only for roles no folder has yet.
///
/// Without SPECIAL-USE every role is guessed. With SPECIAL-USE the server's
/// attributes are authoritative, **except** for Junk and Trash: threading keeps
/// those folders apart from all others ([`crate::thread::ThreadScope`]), and an
/// unmarked `Spam` folder without a role would let its messages join Inbox
/// threads. So those two are guessed whenever no folder carries them (failing
/// closed).
fn assign_fallback_roles(folders: &mut [RemoteFolder], special_use: bool) {
    const NAMES: &[(FolderRole, &[&str])] = &[
        (
            FolderRole::Sent,
            &[
                "sent",
                "sent items",
                "sent messages",
                "sent mail",
                "gesendet",
                "gesendete objekte",
                "gesendete elemente",
            ],
        ),
        (FolderRole::Drafts, &["drafts", "draft", "entwürfe"]),
        (
            FolderRole::Trash,
            &[
                "trash",
                "deleted items",
                "deleted messages",
                "papierkorb",
                "gelöschte elemente",
            ],
        ),
        (
            FolderRole::Junk,
            &["junk", "spam", "junk e-mail", "junk email"],
        ),
        (FolderRole::Archive, &["archive", "archiv"]),
    ];
    for (role, names) in NAMES {
        if special_use && !matches!(role, FolderRole::Junk | FolderRole::Trash) {
            continue;
        }
        if folders.iter().any(|f| f.role == Some(*role)) {
            continue;
        }
        let candidate = folders.iter_mut().find(|f| {
            if f.role.is_some() || !f.selectable {
                return false;
            }
            let leaf = match f.delimiter.as_deref() {
                Some(d) if !d.is_empty() => {
                    // Top level, or directly below INBOX (Courier-style "INBOX.Sent").
                    let mut segments: Vec<&str> = f.name.split(d).collect();
                    if segments.len() == 2 && segments[0].eq_ignore_ascii_case("INBOX") {
                        segments.remove(0);
                    }
                    if segments.len() != 1 {
                        return false;
                    }
                    segments[0].to_lowercase()
                }
                _ => f.name.to_lowercase(),
            };
            names.contains(&leaf.as_str())
        });
        if let Some(folder) = candidate {
            folder.role = Some(*role);
        }
    }
}

fn addresses(list: Option<&Vec<imap_proto::Address<'_>>>) -> Vec<EmailAddress> {
    let Some(list) = list else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|a| {
            // Group start/end markers have no host.
            let mailbox = a.mailbox.as_deref()?;
            let host = a.host.as_deref()?;
            let address = crate::nul_text::clean(format!(
                "{}@{}",
                String::from_utf8_lossy(mailbox),
                String::from_utf8_lossy(host)
            ));
            let name = a
                .name
                .as_deref()
                .map(decode_header_text)
                .filter(|n| !n.is_empty());
            Some(EmailAddress { name, address })
        })
        .collect()
}

fn envelope_data(env: &imap_proto::Envelope<'_>) -> EnvelopeData {
    let text = |v: &Option<std::borrow::Cow<'_, [u8]>>| {
        v.as_deref()
            .map(|b| crate::nul_text::clean(String::from_utf8_lossy(b).trim().to_owned()))
            .filter(|s| !s.is_empty())
    };
    EnvelopeData {
        date: text(&env.date),
        subject: env.subject.as_deref().map(decode_header_text),
        from: addresses(env.from.as_ref()),
        to: addresses(env.to.as_ref()),
        cc: addresses(env.cc.as_ref()),
        in_reply_to: text(&env.in_reply_to),
        message_id: text(&env.message_id),
    }
}

/// Whether a `BODYSTRUCTURE` contains attachments: parts with an `attachment`
/// disposition, or non-text leaf parts that are not inline images referenced by
/// `Content-ID`.
pub(crate) fn has_attachments(body: &BodyStructure<'_>) -> bool {
    match body {
        BodyStructure::Multipart { bodies, .. } => bodies.iter().any(has_attachments),
        BodyStructure::Basic { common, other, .. } => {
            let disposition = common
                .disposition
                .as_ref()
                .map(|d| d.ty.to_ascii_lowercase());
            match disposition.as_deref() {
                Some("attachment") => true,
                Some("inline") => other.id.is_none(),
                _ => other.id.is_none() || common.ty.ty.eq_ignore_ascii_case("application"),
            }
        }
        BodyStructure::Text { common, .. } => common
            .disposition
            .as_ref()
            .is_some_and(|d| d.ty.eq_ignore_ascii_case("attachment")),
        BodyStructure::Message { common, .. } => !common
            .disposition
            .as_ref()
            .is_some_and(|d| d.ty.eq_ignore_ascii_case("inline")),
    }
}

/// The most attachment file names kept for one message (design/mockups/
/// search.html D29).
pub(crate) const MAX_ATTACHMENT_NAMES: usize = 50;
/// The most characters of one attachment file name kept.
pub(crate) const MAX_ATTACHMENT_NAME_CHARS: usize = 255;
/// The most bytes of all of a message's attachment file names together.
pub(crate) const MAX_ATTACHMENT_NAMES_BYTES: usize = 4096;

/// Keeps `name` (an attachment's file name, already decoded) in `names`
/// within the limits above: control characters made spaces, white space
/// runs one space, cut to 255 characters; blank names and repeats are left
/// out. Returns `false` once no more fit.
pub(crate) fn push_attachment_name(names: &mut Vec<String>, name: &str) -> bool {
    if names.len() >= MAX_ATTACHMENT_NAMES {
        return false;
    }
    let tidy: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_ATTACHMENT_NAME_CHARS)
        .collect();
    let tidy = crate::nul_text::clean(tidy);
    if tidy.is_empty() || names.contains(&tidy) {
        return true;
    }
    let used: usize = names.iter().map(|n| n.len() + 1).sum();
    if used + tidy.len() > MAX_ATTACHMENT_NAMES_BYTES {
        return false;
    }
    names.push(tidy);
    true
}

/// The file names of a `BODYSTRUCTURE`'s parts: a disposition's `filename`
/// (or `filename*`), else a content type's `name`, RFC 2047 words decoded,
/// outside attached messages, at most 500 parts deep or wide, within the
/// limits of [`push_attachment_name`]. Only names: never a part's content.
pub(crate) fn attachment_names(body: &BodyStructure<'_>) -> Vec<String> {
    fn param<'p>(params: &'p imap_proto::BodyParams<'_>, key: &str) -> Option<&'p str> {
        params
            .as_ref()?
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_ref())
    }
    fn name_of(common: &imap_proto::BodyContentCommon<'_>) -> Option<String> {
        let from_disposition = common
            .disposition
            .as_ref()
            .and_then(|d| param(&d.params, "filename").or_else(|| param(&d.params, "filename*")));
        let raw = from_disposition.or_else(|| param(&common.ty.params, "name"))?;
        // `filename*` (RFC 2231): `charset'lang'percent-encoded`.
        let raw = match raw.splitn(3, '\'').collect::<Vec<_>>()[..] {
            [charset, _, encoded] if charset.eq_ignore_ascii_case("utf-8") => {
                percent_decode(encoded).unwrap_or_else(|| raw.to_owned())
            }
            _ => raw.to_owned(),
        };
        Some(crate::mime::decode_header_text(raw.as_bytes()))
    }
    fn percent_decode(s: &str) -> Option<String> {
        let bytes = s.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                let hex = s.get(i + 1..i + 3)?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        }
        String::from_utf8(out).ok()
    }
    fn walk(body: &BodyStructure<'_>, budget: &mut usize, names: &mut Vec<String>) -> bool {
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        match body {
            BodyStructure::Multipart { bodies, .. } => {
                bodies.iter().all(|b| walk(b, budget, names))
            }
            BodyStructure::Text { common, .. }
            | BodyStructure::Basic { common, .. }
            | BodyStructure::Message { common, .. } => match name_of(common) {
                Some(name) => push_attachment_name(names, &name),
                None => true,
            },
        }
    }
    let mut names = Vec::new();
    walk(body, &mut 500, &mut names);
    names
}

/// Whether a `BODYSTRUCTURE` holds a calendar part (`text/calendar`,
/// `application/ics` or `application/calendar`, as
/// [`crate::calendar::itip::calendar_parts`] reads), outside attached
/// messages, at most 500 parts deep or wide.
pub(crate) fn has_calendar(body: &BodyStructure<'_>) -> bool {
    fn walk(body: &BodyStructure<'_>, budget: &mut usize) -> bool {
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        match body {
            BodyStructure::Multipart { bodies, .. } => bodies.iter().any(|b| walk(b, budget)),
            BodyStructure::Text { common, .. } | BodyStructure::Basic { common, .. } => {
                let (ty, sub) = (common.ty.ty.as_ref(), common.ty.subtype.as_ref());
                (ty.eq_ignore_ascii_case("text") && sub.eq_ignore_ascii_case("calendar"))
                    || (ty.eq_ignore_ascii_case("application")
                        && (sub.eq_ignore_ascii_case("ics")
                            || sub.eq_ignore_ascii_case("calendar")))
            }
            BodyStructure::Message { .. } => false,
        }
    }
    walk(body, &mut 500)
}

/// The one `UID` of a parsed `FETCH` response: `None` if absent (or 0), `Err` if the
/// response carries more than one. Every use of a response's UID goes through
/// this, so the UID that passes a filter is the UID that is stored.
fn single_uid(attrs: &[AttributeValue<'_>]) -> Result<Option<u32>> {
    let mut uids = attrs.iter().filter_map(|a| match a {
        AttributeValue::Uid(uid) => Some(*uid),
        _ => None,
    });
    let first = uids.next();
    if uids.next().is_some() {
        return Err(duplicate_uid());
    }
    Ok(first.filter(|&uid| uid != 0))
}

/// Flags of a solicited response, within [`MAX_KEYWORDS`] and [`MAX_KEYWORD_LEN`]
/// (over-long flags are dropped, extra ones cut off), so a server cannot make the
/// store keep megabytes of keywords per message.
fn capped_flags(flags: &[std::borrow::Cow<'_, str>]) -> Vec<String> {
    flags
        .iter()
        .filter(|f| f.len() <= MAX_KEYWORD_LEN)
        .take(MAX_KEYWORDS)
        .map(std::string::ToString::to_string)
        .collect()
}

/// The error for a `LIST` with more than [`MAX_FOLDERS`] folders.
pub(crate) fn too_many_folders() -> Error {
    Error::TooMany(format!(
        "the server lists more than {MAX_FOLDERS} folders; the folder list was not updated"
    ))
}

/// Cuts the `BODY[]` literal out of a complete `FETCH` response for `uid`, reusing
/// the response's buffer.
fn body_from_response(mut raw: Vec<u8>, uid: u32) -> Result<Option<Vec<u8>>> {
    let span = {
        let Some(Response::Fetch(_, attrs)) = parse_response(&raw) else {
            return Err(Error::protocol(
                "could not parse the FETCH response with the message body",
            ));
        };
        if single_uid(&attrs)? != Some(uid) {
            return Ok(None);
        }
        let data = attrs.iter().find_map(|a| match a {
            AttributeValue::BodySection {
                section: None,
                data: Some(data),
                ..
            }
            | AttributeValue::Rfc822(Some(data)) => Some(data),
            _ => None,
        });
        let Some(data) = data else {
            return Ok(None);
        };
        let base = raw.as_ptr() as usize;
        let start = (data.as_ptr() as usize).wrapping_sub(base);
        if start <= raw.len() && data.len() <= raw.len() - start {
            Ok((start, data.len()))
        } else {
            // Not a view into the response (the parser copied it).
            Err(data.to_vec())
        }
    };
    match span {
        Ok((start, len)) => {
            raw.truncate(start + len);
            raw.drain(..start);
            Ok(Some(raw))
        }
        Err(copy) => Ok(Some(copy)),
    }
}

fn fetched_from_attrs(attrs: &[AttributeValue<'_>], uid: u32) -> Fetched {
    let mut f = Fetched {
        uid,
        ..Fetched::default()
    };
    for attr in attrs {
        match attr {
            AttributeValue::Flags(flags) => f.flags = Some(capped_flags(flags)),
            AttributeValue::ModSeq(m) => f.modseq = Some(*m),
            AttributeValue::Rfc822Size(s) => f.size = Some(*s),
            AttributeValue::InternalDate(d) => f.internal_date = Some(d.to_string()),
            AttributeValue::Envelope(env) => f.envelope = Some(envelope_data(env)),
            AttributeValue::BodyStructure(b) => {
                f.has_attachments = Some(has_attachments(b));
                f.has_calendar = Some(has_calendar(b));
                f.attachment_names = Some(attachment_names(b));
            }
            AttributeValue::BodySection { section, data, .. } => {
                let data = data.as_deref().map(<[u8]>::to_vec);
                match section {
                    Some(SectionPath::Full(MessageSection::Header)) => f.header = data,
                    Some(SectionPath::Full(MessageSection::Text)) => f.text = data,
                    _ => {}
                }
            }
            _ => {}
        }
    }
    f
}

/// Whether a raw untagged response is `* LIST ...`.
fn is_list_response(raw: &[u8]) -> bool {
    raw.get(..7)
        .is_some_and(|w| w.eq_ignore_ascii_case(b"* LIST "))
}

/// Whether the mailbox name of a raw `* LIST (<attributes>) <delimiter> <name>`
/// response is a quoted string. Attributes are atoms (no parentheses or quotes
/// inside the list) and the delimiter is `NIL` or a quoted string.
fn list_name_is_quoted(raw: &[u8]) -> bool {
    let Some(rest) = raw.get(7..) else {
        return false;
    };
    let Some(close) = rest.iter().position(|&b| b == b')') else {
        return false;
    };
    let mut i = close + 1;
    while rest.get(i) == Some(&b' ') {
        i += 1;
    }
    // The delimiter.
    match rest.get(i) {
        Some(b'"') => {
            i += 1;
            while i < rest.len() && rest[i] != b'"' {
                i += if rest[i] == b'\\' { 2 } else { 1 };
            }
            i += 1;
        }
        _ => {
            while i < rest.len() && rest[i] != b' ' {
                i += 1;
            }
        }
    }
    while rest.get(i) == Some(&b' ') {
        i += 1;
    }
    rest.get(i) == Some(&b'"')
}

/// The folder a raw `LIST` response describes, or `None` if it cannot be parsed.
///
/// `imap-proto` hands a quoted name over with its escapes (`\"`, `\\`) still in
/// place, and a literal verbatim, without saying which it was. The path must be
/// the real name, or commands naming the folder (which escape it again) would
/// name another one: so the escapes are removed only from a name that was
/// quoted. The delimiter is always a quoted string (or `NIL`).
fn list_folder(raw: &[u8]) -> Option<RemoteFolder> {
    let Some(Response::MailboxData(MailboxDatum::List(list))) = parse_response(raw) else {
        return None;
    };
    let name = if list_name_is_quoted(raw) {
        unescape_quoted(&list.name)
    } else {
        list.name.to_string()
    };
    let delimiter = list.delimiter.as_deref().map(unescape_quoted);
    // A path with U+0000 cannot be stored ([`crate::nul_text`]), and a replaced
    // one could name another, real folder: such a folder is left out.
    if name.contains('\0') || delimiter.as_deref().is_some_and(|d| d.contains('\0')) {
        return None;
    }
    Some(remote_folder(
        &name,
        delimiter.as_deref(),
        &list.name_attributes,
    ))
}

/// Removes the escapes of an IMAP quoted string (`\"` and `\\`).
fn unescape_quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some(next @ ('\\' | '"')) => out.push(next),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The keyword rules of a `PERMANENTFLAGS` list (D8): `\*` lets new keywords
/// be kept; the keywords listed (not `\...` flags) are kept already. Only
/// keywords that could be tags are remembered (each passes
/// [`crate::tags::Keyword::new`], so at most 50 bytes), at most 200.
fn permanent_keyword_rules<S: AsRef<str>>(flags: &[S]) -> crate::tags::KeywordRules {
    crate::tags::KeywordRules {
        read_only: false,
        any_new: flags.iter().any(|f| f.as_ref() == "\\*"),
        keywords: flags
            .iter()
            .map(AsRef::as_ref)
            .filter(|f| f.len() <= MAX_KEYWORD_LEN && crate::tags::Keyword::new(f).is_ok())
            .take(200)
            .map(str::to_owned)
            .collect(),
    }
}

/// The set for a changing command: `uids` must be non-empty, ascending and free of
/// 0 and duplicates, so the set names exactly those messages and never `*`, and
/// its set at most [`MAX_UID_SET_LEN`] bytes long (callers split with
/// [`uid_batches`]).
fn checked_set(uids: &[u32]) -> Result<String> {
    if uids.is_empty() || uids[0] == 0 || uids.windows(2).any(|w| w[0] >= w[1]) {
        return Err(Error::Internal(
            "invalid UID list for a changing command".into(),
        ));
    }
    let set = uid_set(uids);
    if set.len() > MAX_UID_SET_LEN {
        return Err(Error::Internal(
            "UID list too long for one changing command".into(),
        ));
    }
    Ok(set)
}

/// Longest UID set one changing command (or the `UID SEARCH` that checks it)
/// carries, in bytes. Servers limit command lines (often to a few kilobytes), so
/// a long selection is split into several commands.
pub(crate) const MAX_UID_SET_LEN: usize = 1000;

/// Splits sorted UIDs into consecutive slices whose sets ([`uid_set`]) are at
/// most `max_len` bytes long. A range is never split, so every set stays as
/// compact as the whole one would be.
pub(crate) fn uid_batches(uids: &[u32], max_len: usize) -> Vec<&[u32]> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut len = 0usize;
    let mut i = 0;
    while i < uids.len() {
        // One run of consecutive UIDs: `a` or `a:b`.
        let mut end = i;
        while end + 1 < uids.len() && uids[end + 1] == uids[end].wrapping_add(1) {
            end += 1;
        }
        let run = if end == i {
            digits(uids[i])
        } else {
            digits(uids[i]) + 1 + digits(uids[end])
        };
        let added = if len == 0 { run } else { run + 1 };
        if len > 0 && len + added > max_len {
            out.push(&uids[start..i]);
            start = i;
            len = run;
        } else {
            len += added;
        }
        i = end + 1;
    }
    if start < uids.len() {
        out.push(&uids[start..]);
    }
    out
}

fn digits(n: u32) -> usize {
    n.checked_ilog10().map_or(1, |d| d as usize + 1)
}

/// Formats sorted UIDs as a compact sequence set, e.g. `1:3,7,9:10`.
pub(crate) fn uid_set(uids: &[u32]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < uids.len() {
        let start = uids[i];
        let mut end = start;
        while i + 1 < uids.len() && uids[i + 1] == end.wrapping_add(1) {
            i += 1;
            end = uids[i];
        }
        if !out.is_empty() {
            out.push(',');
        }
        if start == end {
            out.push_str(&start.to_string());
        } else {
            let _ = write!(out, "{start}:{end}");
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only `NO [AUTHENTICATIONFAILED]` says plainly that the password is wrong;
    /// a bare `NO` and `NO [ALERT]` are refusals that do not say why.
    #[test]
    fn only_authenticationfailed_refuses_the_credentials_plainly() {
        use TaggedStatus::{Bad, No};
        for (status, code, rejected, refused) in [
            (No, Some("AUTHENTICATIONFAILED"), true, true),
            (No, None, true, false),
            (No, Some("ALERT"), true, false),
            (No, Some("UNAVAILABLE"), false, false),
            (No, Some("CONTACTADMIN"), false, false),
            (Bad, Some("AUTHENTICATIONFAILED"), false, false),
            (Bad, None, false, false),
        ] {
            assert_eq!(
                login_rejected(status, code),
                rejected,
                "{status:?} {code:?}"
            );
            assert_eq!(
                credentials_refused(status, code),
                refused,
                "{status:?} {code:?}"
            );
        }
    }

    /// Escapes are removed from a quoted mailbox name only: a literal name is the
    /// name exactly as sent, backslashes and quotes included.
    #[test]
    fn list_names_are_unescaped_only_when_quoted() {
        let quoted = list_folder(b"* LIST (\\HasNoChildren) \"/\" \"A\\\\B\\\"C\"\r\n").unwrap();
        assert_eq!(quoted.path, "A\\B\"C");
        let literal =
            list_folder(b"* LIST (\\HasNoChildren) \"/\" {9}\r\nA\\\\B\\\"C\"D\r\n").unwrap();
        assert_eq!(literal.path, "A\\\\B\\\"C\"D");
        let atom = list_folder(b"* LIST () NIL Plain\r\n").unwrap();
        assert_eq!(atom.path, "Plain");
        assert_eq!(atom.delimiter, None);
        let escaped_delimiter =
            list_folder(b"* LIST (\\Noselect) \"\\\\\" {4}\r\nA\\\"B\r\n").unwrap();
        assert_eq!(escaped_delimiter.delimiter.as_deref(), Some("\\"));
        assert_eq!(escaped_delimiter.path, "A\\\"B");
        let quoted_after_escaped_delimiter =
            list_folder(b"* LIST () \"\\\\\" \"X\\\\Y\"\r\n").unwrap();
        assert_eq!(quoted_after_escaped_delimiter.path, "X\\Y");
        assert!(list_folder(b"* SEARCH 1\r\n").is_none());
    }

    /// U+0000 cannot be stored: a path holding it is left out (a replaced
    /// one could name another folder); a shown name decoded to it is cleaned.
    #[test]
    fn list_names_with_nul_are_left_out_or_cleaned() {
        assert!(list_folder(b"* LIST () \"/\" {3}\r\nA\0B\r\n").is_none());
        let encoded = list_folder(b"* LIST () \"/\" \"A&AAA-B\"\r\n").unwrap();
        assert_eq!(encoded.path, "A&AAA-B");
        assert_eq!(encoded.name, "A\u{FFFD}B");
    }

    #[test]
    fn uid_sets() {
        assert_eq!(uid_set(&[1, 2, 3, 7, 9, 10]), "1:3,7,9:10");
        assert_eq!(uid_set(&[5]), "5");
        assert_eq!(uid_set(&[]), "");
    }

    #[test]
    fn uid_batches_bound_the_set_length() {
        assert_eq!(uid_batches(&[], 10), Vec::<&[u32]>::new());
        assert_eq!(uid_batches(&[1, 2, 3, 7], 1000), vec![&[1, 2, 3, 7][..]]);
        // "1:3" + ",7" is 5 bytes; ",9" would make 7.
        assert_eq!(
            uid_batches(&[1, 2, 3, 7, 9, 11], 6),
            vec![&[1, 2, 3, 7][..], &[9, 11][..]]
        );
        // Every other UID up to 100 000: no ranges, many batches, none too long,
        // all UIDs kept in order.
        let uids: Vec<u32> = (1..100_000).step_by(2).collect();
        let batches = uid_batches(&uids, MAX_UID_SET_LEN);
        assert!(batches.len() > 100);
        for b in &batches {
            assert!(uid_set(b).len() <= MAX_UID_SET_LEN, "{}", uid_set(b).len());
        }
        let joined: Vec<u32> = batches.concat();
        assert_eq!(joined, uids);
        // One run, whatever its size, is one batch.
        let run: Vec<u32> = (1_000_000..1_010_000).collect();
        assert_eq!(uid_batches(&run, 20).len(), 1);
    }

    #[test]
    fn parses_search_forms_imap_proto_rejects() {
        // imap-proto cannot parse these; finding 5.
        assert!(Response::parse(b"* SEARCH 2 5 (MODSEQ 917)\r\n").is_err());
        assert!(Response::parse(b"* ESEARCH (TAG \"W3\") UID ALL 1:3,7\r\n").is_err());

        let mut out = Vec::new();
        assert!(parse_search(b"* SEARCH 2 5 (MODSEQ 917)", &mut out).unwrap());
        assert_eq!(out, [2, 5]);
        out.clear();
        assert!(parse_search(b"* ESEARCH (TAG \"W3\") UID ALL 1:3,7 COUNT 4", &mut out).unwrap());
        assert_eq!(out, [1, 2, 3, 7]);
        out.clear();
        assert!(parse_search(b"* ESEARCH (TAG \"W3\") UID", &mut out).unwrap());
        assert_eq!(out, Vec::<u32>::new());
        assert!(!parse_search(b"* ENABLED QRESYNC", &mut out).unwrap());
        assert!(parse_search(b"* SEARCH 1 x", &mut out).is_err());
        assert!(parse_search(b"* SEARCH 1 (MODSEQ x)", &mut out).is_err());
        assert!(
            parse_search(b"* ESEARCH ALL 1:3", &mut out).is_err(),
            "not UIDs"
        );
        assert!(
            parse_search(b"* ESEARCH UID ALL 1:4294967295", &mut out).is_err(),
            "over the result budget"
        );
    }

    #[test]
    fn hostile_search_answers_keep_only_the_newest() {
        use crate::imap::search::Newest;
        let mut newest = Newest::new(3);
        // Every UID there is, then reversed and overlapping ranges with UID
        // 0, then a plain list with repeats: a few steps each.
        for line in [
            &b"* ESEARCH (TAG \"A1\") UID ALL 1:4294967295"[..],
            b"* ESEARCH UID ALL 9:2,0,5:5,4:6",
            b"* SEARCH 0 7 7 7",
            b"* ESEARCH UID ALL 1:4294967295",
        ] {
            assert!(parse_search(line, &mut newest).unwrap());
        }
        let (uids, matched) = newest.finish();
        assert_eq!(uids, [4_294_967_293, 4_294_967_294, 4_294_967_295]);
        // Counted as the server said (the engine caps it at EXISTS).
        assert_eq!(matched, 2 * 4_294_967_295 + 8 + 1 + 3 + 3);
        for bad in [
            &b"* ESEARCH UID ALL *"[..],
            b"* ESEARCH UID ALL 1:*",
            b"* ESEARCH UID ALL 4294967296",
            b"* ESEARCH UID ALL -1",
            b"* ESEARCH UID ALL",
            b"* ESEARCH ALL 1:3",
            b"* SEARCH *",
        ] {
            let mut newest = Newest::new(3);
            assert!(
                parse_search(bad, &mut newest).is_err(),
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn parses_requested_uid_sets() {
        let set = parse_uid_set("1:3,7,9:*");
        assert!(in_ranges(&set, 2) && in_ranges(&set, 7) && in_ranges(&set, u32::MAX));
        assert!(!in_ranges(&set, 5) && !in_ranges(&set, 8));
    }

    fn rf(name: &str, delim: &str) -> RemoteFolder {
        remote_folder(name, Some(delim), &[])
    }

    #[test]
    fn fallback_roles_by_name() {
        let mut folders = vec![
            rf("INBOX", "."),
            rf("INBOX.Sent", "."),
            rf("INBOX.Projects.Trash", "."),
            rf("Trash", "."),
            rf("Spam", "."),
        ];
        assign_fallback_roles(&mut folders, false);
        let roles: Vec<_> = folders.iter().map(|f| f.role).collect();
        assert_eq!(
            roles,
            vec![
                Some(FolderRole::Inbox),
                Some(FolderRole::Sent),
                None,
                Some(FolderRole::Trash),
                Some(FolderRole::Junk)
            ]
        );
    }

    #[test]
    fn special_use_wins_over_names() {
        let mut folders = vec![
            remote_folder("Sent", Some("/"), &[]),
            remote_folder("Gesendet", Some("/"), &[NameAttribute::Sent]),
            remote_folder("Entw&APw-rfe", Some("/"), &[NameAttribute::Drafts]),
        ];
        assign_fallback_roles(&mut folders, false);
        assert_eq!(folders[0].role, None);
        assert_eq!(folders[1].role, Some(FolderRole::Sent));
        assert_eq!(folders[2].name, "Entwürfe");
        assert_eq!(folders[2].path, "Entw&APw-rfe");
    }

    /// Finding 8 (second review): with SPECIAL-USE, an unmarked `Spam` or `Trash`
    /// folder used to get no role, so its messages joined Inbox threads. Junk and
    /// Trash are guessed by name whenever no folder carries them; other roles stay
    /// as the server marks them.
    #[test]
    fn junk_and_trash_fall_back_to_names_under_special_use() {
        let mut folders = vec![
            remote_folder("INBOX", Some("/"), &[]),
            remote_folder("Sent", Some("/"), &[]),
            remote_folder("Spam", Some("/"), &[]),
            remote_folder("Trash", Some("/"), &[]),
        ];
        assign_fallback_roles(&mut folders, true);
        let roles: Vec<_> = folders.iter().map(|f| f.role).collect();
        assert_eq!(
            roles,
            [
                Some(FolderRole::Inbox),
                None,
                Some(FolderRole::Junk),
                Some(FolderRole::Trash)
            ]
        );
        // A marked folder wins; the name is not used then.
        let mut folders = vec![
            remote_folder("Spam", Some("/"), &[]),
            remote_folder("Bulk", Some("/"), &[NameAttribute::Junk]),
        ];
        assign_fallback_roles(&mut folders, true);
        assert_eq!(folders[0].role, None);
        assert_eq!(folders[1].role, Some(FolderRole::Junk));
    }

    fn fetch_attrs(raw: &[u8]) -> Vec<AttributeValue<'_>> {
        match Response::parse(raw).unwrap().1 {
            Response::Fetch(_, attrs) => attrs,
            other => panic!("not a fetch: {other:?}"),
        }
    }

    /// Finding 7 (second review): the filter used the first `UID`, the store the
    /// last. There is one extraction now, and two UIDs are an error.
    #[test]
    fn fetch_responses_have_exactly_one_uid() {
        let raw = b"* 1 FETCH (UID 5 FLAGS () UID 4000000000)\r\n";
        assert_eq!(single_uid(&fetch_attrs(raw)), Err(duplicate_uid()));
        assert_eq!(
            single_uid(&fetch_attrs(b"* 1 FETCH (UID 5 FLAGS ())\r\n")),
            Ok(Some(5))
        );
        assert_eq!(
            single_uid(&fetch_attrs(b"* 1 FETCH (FLAGS ())\r\n")),
            Ok(None)
        );
        // Ignored as unsolicited data too.
        let mut unsolicited = Unsolicited::default();
        Session::record_unsolicited_flags(&mut unsolicited, &fetch_attrs(raw));
        assert_eq!(unsolicited.flag_updates.len(), 0);
    }

    /// Finding 2 (second review): unsolicited flag data was capped by count only,
    /// so a few huge keyword lists could hold gigabytes. Oversized lists and data
    /// over the byte budget are dropped and mark the flags for a full resync.
    #[test]
    fn unsolicited_flags_are_bounded_in_bytes() {
        let keywords: Vec<String> = (0..=MAX_KEYWORDS).map(|i| format!("k{i}")).collect();
        let many = format!("* 1 FETCH (UID 1 FLAGS ({}))\r\n", keywords.join(" "));
        let mut unsolicited = Unsolicited::default();
        Session::record_unsolicited_flags(&mut unsolicited, &fetch_attrs(many.as_bytes()));
        assert_eq!(unsolicited.flag_updates.len(), 0);
        assert!(unsolicited.flags_dropped);

        let long = format!(
            "* 1 FETCH (UID 1 FLAGS ({}))\r\n",
            "x".repeat(MAX_KEYWORD_LEN + 1)
        );
        let mut unsolicited = Unsolicited::default();
        Session::record_unsolicited_flags(&mut unsolicited, &fetch_attrs(long.as_bytes()));
        assert!(unsolicited.flag_updates.is_empty() && unsolicited.flags_dropped);

        // Within the per-message caps, but over the byte budget in total.
        let line = format!(
            "* 1 FETCH (UID 7 FLAGS ({}))\r\n",
            vec!["y".repeat(MAX_KEYWORD_LEN); MAX_KEYWORDS].join(" ")
        );
        let attrs = fetch_attrs(line.as_bytes());
        let mut unsolicited = Unsolicited::default();
        for _ in 0..MAX_UNSOLICITED_FLAG_BYTES / (MAX_KEYWORD_LEN * MAX_KEYWORDS) + 2 {
            Session::record_unsolicited_flags(&mut unsolicited, &attrs);
        }
        assert!(unsolicited.flags_dropped);
        assert!(unsolicited.flag_bytes <= MAX_UNSOLICITED_FLAG_BYTES);
        assert_ne!(unsolicited.flag_updates.len(), 0);

        // Solicited flags are cut to the caps instead.
        let fetched = fetched_from_attrs(&fetch_attrs(many.as_bytes()), 1);
        assert_eq!(fetched.flags.unwrap().len(), MAX_KEYWORDS);
    }

    #[test]
    fn body_is_cut_out_of_the_response() {
        let raw = b"* 3 FETCH (UID 9 BODY[] {5}\r\nhello)\r\n".to_vec();
        assert_eq!(
            body_from_response(raw.clone(), 9).unwrap().as_deref(),
            Some(&b"hello"[..])
        );
        assert_eq!(body_from_response(raw, 8).unwrap(), None);
    }

    #[test]
    fn parses_fetch_with_envelope_and_bodystructure() {
        let raw = b"* 1 FETCH (UID 42 FLAGS (\\Seen $Forwarded) MODSEQ (12345) RFC822.SIZE 2048 \
INTERNALDATE \"17-Jul-1996 02:44:25 -0700\" \
ENVELOPE (\"Wed, 17 Jul 1996 02:23:25 -0700\" \"=?UTF-8?Q?Gr=C3=BC=C3=9Fe?=\" \
((\"=?ISO-8859-1?Q?Andr=E9?=\" NIL \"andre\" \"example.org\")) NIL NIL \
((NIL NIL \"bob\" \"example.org\")(NIL NIL \"team\" NIL)(NIL NIL \"x\" \"y.z\")(NIL NIL NIL NIL)) NIL NIL \
\"<parent@example.org>\" \"<child@example.org>\") \
BODYSTRUCTURE ((\"TEXT\" \"PLAIN\" (\"CHARSET\" \"UTF-8\") NIL NIL \"7BIT\" 10 1 NIL NIL NIL NIL)\
(\"APPLICATION\" \"PDF\" (\"NAME\" \"a.pdf\") NIL NIL \"BASE64\" 100 NIL (\"ATTACHMENT\" (\"FILENAME\" \"a.pdf\")) NIL NIL) \
\"MIXED\" (\"BOUNDARY\" \"b\") NIL NIL NIL) \
BODY[HEADER.FIELDS (REFERENCES)] {24}\r\nReferences: <root@x>\r\n\r\n \
BODY[TEXT]<0> {5}\r\nHello)\r\n";
        let (_, resp) = Response::parse(raw).unwrap();
        let Response::Fetch(_, attrs) = resp else {
            panic!("not a fetch")
        };
        let f = fetched_from_attrs(&attrs, single_uid(&attrs).unwrap().unwrap());
        assert_eq!(f.uid, 42);
        assert_eq!(f.modseq, Some(12345));
        assert_eq!(f.size, Some(2048));
        assert_eq!(f.has_attachments, Some(true));
        assert_eq!(f.text.as_deref(), Some(&b"Hello"[..]));
        assert!(f.header.as_deref().unwrap().starts_with(b"References"));
        let env = f.envelope.unwrap();
        assert_eq!(env.subject.as_deref(), Some("Grüße"));
        assert_eq!(env.from[0].name.as_deref(), Some("André"));
        assert_eq!(env.from[0].address, "andre@example.org");
        assert_eq!(env.to.len(), 2, "group markers are skipped: {:?}", env.to);
        assert_eq!(env.in_reply_to.as_deref(), Some("<parent@example.org>"));
        assert_eq!(env.message_id.as_deref(), Some("<child@example.org>"));
        assert_eq!(f.has_calendar, Some(false));
    }

    /// A calendar part anywhere (but inside an attached message) marks the
    /// message as holding an invitation; nothing else does.
    #[test]
    fn a_calendar_part_is_seen_in_the_structure() {
        let structure = |body: &str| {
            let raw = format!("* 1 FETCH (UID 7 BODYSTRUCTURE {body})\r\n").into_bytes();
            let (_, resp) = Response::parse(&raw).unwrap();
            let Response::Fetch(_, attrs) = resp else {
                panic!("not a fetch")
            };
            fetched_from_attrs(&attrs, 7).has_calendar
        };
        let text =
            "(\"TEXT\" \"PLAIN\" (\"CHARSET\" \"UTF-8\") NIL NIL \"7BIT\" 10 1 NIL NIL NIL NIL)";
        let cal = "(\"TEXT\" \"CALENDAR\" (\"METHOD\" \"REQUEST\") NIL NIL \"7BIT\" 10 1 NIL NIL NIL NIL)";
        let ics = "(\"APPLICATION\" \"ICS\" NIL NIL NIL \"BASE64\" 10 NIL NIL NIL NIL)";
        assert_eq!(structure(text), Some(false));
        assert_eq!(
            structure(&format!("({text}{cal} \"ALTERNATIVE\" NIL NIL NIL NIL)")),
            Some(true)
        );
        assert_eq!(
            structure(&format!("({text}{ics} \"MIXED\" NIL NIL NIL NIL)")),
            Some(true)
        );
        // An invitation inside a forwarded message is that message's.
        let forwarded = format!(
            "(\"MESSAGE\" \"RFC822\" NIL NIL NIL \"7BIT\" 100 \
             (NIL NIL NIL NIL NIL NIL NIL NIL NIL NIL) {cal} 5 NIL NIL NIL NIL)"
        );
        assert_eq!(
            structure(&format!("({text}{forwarded} \"MIXED\" NIL NIL NIL NIL)")),
            Some(false)
        );
    }

    /// Attachment file names come from the disposition's `filename` (also
    /// RFC 2231 `filename*`), else the type's `name`, RFC 2047 words
    /// decoded; inside an attached message nothing is read; the limits hold.
    #[test]
    fn attachment_names_are_read_from_the_structure() {
        let names_of = |body: &str| {
            let raw = format!("* 1 FETCH (UID 7 BODYSTRUCTURE {body})\r\n").into_bytes();
            let (_, resp) = Response::parse(&raw).unwrap();
            let Response::Fetch(_, attrs) = resp else {
                panic!("not a fetch")
            };
            fetched_from_attrs(&attrs, 7).attachment_names.unwrap()
        };
        let text =
            "(\"TEXT\" \"PLAIN\" (\"CHARSET\" \"UTF-8\") NIL NIL \"7BIT\" 10 1 NIL NIL NIL NIL)";
        let pdf = "(\"APPLICATION\" \"PDF\" (\"NAME\" \"ignored.pdf\") NIL NIL \"BASE64\" 10 NIL \
                   (\"ATTACHMENT\" (\"FILENAME\" \"Contract 2026.pdf\")) NIL NIL)";
        let named = "(\"IMAGE\" \"PNG\" (\"NAME\" \"=?UTF-8?B?aGFmZW4ucG5n?=\") NIL NIL \"BASE64\" 10 NIL NIL NIL NIL)";
        let star = "(\"APPLICATION\" \"OCTET-STREAM\" NIL NIL NIL \"BASE64\" 10 NIL \
                    (\"ATTACHMENT\" (\"FILENAME*\" \"utf-8''gr%C3%BC%C3%9Fe.txt\")) NIL NIL)";
        assert_eq!(names_of(text), Vec::<String>::new());
        assert_eq!(
            names_of(&format!(
                "({text}{pdf}{named}{star} \"MIXED\" NIL NIL NIL NIL)"
            )),
            ["Contract 2026.pdf", "hafen.png", "grüße.txt"]
        );
        let forwarded = format!(
            "(\"MESSAGE\" \"RFC822\" NIL NIL NIL \"7BIT\" 100 \
             (NIL NIL NIL NIL NIL NIL NIL NIL NIL NIL) ({text}{pdf} \"MIXED\" NIL NIL NIL NIL) 5 NIL NIL NIL NIL)"
        );
        assert_eq!(
            names_of(&format!("({text}{forwarded} \"MIXED\" NIL NIL NIL NIL)")),
            Vec::<String>::new()
        );
        // The limits: 50 names, 255 characters each, 4 KiB in all, no
        // repeats, control characters made spaces.
        let mut kept = Vec::new();
        assert!(push_attachment_name(&mut kept, "a\u{7}b.txt"));
        assert!(push_attachment_name(&mut kept, "a b.txt"));
        assert_eq!(kept, ["a b.txt"]);
        assert!(push_attachment_name(&mut kept, &"x".repeat(400)));
        assert_eq!(kept[1].chars().count(), MAX_ATTACHMENT_NAME_CHARS);
        let mut many = Vec::new();
        let mut i = 0;
        while push_attachment_name(&mut many, &format!("{i}{}", "n".repeat(200))) {
            i += 1;
        }
        assert!(many.iter().map(|n| n.len() + 1).sum::<usize>() <= MAX_ATTACHMENT_NAMES_BYTES);
        let mut fifty = Vec::new();
        for i in 0..60 {
            push_attachment_name(&mut fifty, &format!("{i}.txt"));
        }
        assert_eq!(fifty.len(), MAX_ATTACHMENT_NAMES);
    }
}
