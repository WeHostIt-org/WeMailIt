//! IMAP wire framing: reading complete responses (including literals), writing
//! commands with tags and literals, and running a command to its tagged completion.
//!
//! Responses are parsed with `imap-proto`. Commands are never logged in full; only
//! the command name is traced, so credentials cannot reach the logs.

use std::time::Duration;

use imap_proto::rfc4315::UidSetMember;
use imap_proto::{Capability, Response, ResponseCode, Status};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::time::{timeout_at, Instant};
use zeroize::Zeroizing;

use crate::error::{server_text, Error, Result};

// Resource limits for everything a server sends. A server is untrusted: one engine
// serves many users, so a single account's server must not be able to exhaust memory,
// the stack or the per-account sync lock. `docs/development.md` lists these.

/// Largest full message body (`BODY[]`) the engine can be configured to accept
/// ([`crate::EngineLimits::max_body_size`] is capped at this).
pub(crate) const MAX_RESPONSE: usize = 256 * 1024 * 1024;
/// Largest single line (without literals) accepted, and the largest response in
/// every other case (a `SEARCH` result for a big mailbox is one long line).
const MAX_LINE: usize = 16 * 1024 * 1024;
/// Largest single literal accepted unless a full message body was requested.
const MAX_LITERAL: usize = 1024 * 1024;
/// Most bytes the server may send in reply to one command (all responses together),
/// unless a full message body was requested.
const MAX_COMMAND_BYTES: usize = 64 * 1024 * 1024;
/// Most responses the server may send in reply to one command.
const MAX_COMMAND_RESPONSES: usize = 500_000;
/// Deepest parenthesis nesting accepted in one response. `imap-proto` parses
/// nested lists (`BODYSTRUCTURE`, body extensions) recursively, so deeper input could
/// overflow the stack. Deeper responses are treated as unparseable.
///
/// Measured on a 2 MiB stack (Tokio's worker default): release builds parse about
/// 400 levels (a few KiB per level), so 64 leaves a wide margin. Unoptimised debug
/// builds need 35-50 KiB per level and overflow above about 40, hence 24 there.
pub(crate) const MAX_NESTING: usize = if cfg!(debug_assertions) { 24 } else { 64 };
/// Time one command may take, from sending it to its tagged completion. Literals
/// extend it (see [`MIN_LITERAL_RATE`]).
const COMMAND_TIMEOUT: Duration = Duration::from_mins(5);
/// Slowest literal transfer accepted, in bytes per second. Every `n` bytes of a
/// literal that actually **arrive** extend the command's deadline by
/// `n / MIN_LITERAL_RATE` seconds; announcing a large literal alone buys nothing. A
/// literal we send (`APPEND`) gets the allowance for its size up front, since its
/// size is ours.
const MIN_LITERAL_RATE: usize = 32 * 1024;

/// The time `bytes` bytes may take at [`MIN_LITERAL_RATE`].
fn rate_allowance(bytes: usize) -> Duration {
    let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
    let rate = u64::try_from(MIN_LITERAL_RATE).unwrap_or(1);
    Duration::from_nanos(bytes.saturating_mul(1_000_000_000) / rate)
}

/// Size limits for the responses to one command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_field_names)]
pub(crate) struct Limits {
    max_literal: usize,
    max_response: usize,
    max_command_bytes: usize,
    max_command_responses: usize,
}

impl Limits {
    /// For every command except a full body fetch.
    pub const DEFAULT: Self = Self {
        max_literal: MAX_LITERAL,
        max_response: MAX_LINE,
        max_command_bytes: MAX_COMMAND_BYTES,
        max_command_responses: MAX_COMMAND_RESPONSES,
    };
    /// For a connection that only watches a mailbox (IMAP IDLE,
    /// [`crate::watch`]): it never fetches anything, so a response (line plus
    /// literals) over 64 KiB, more than 1 MiB or 10 000 responses in reply to
    /// one command (one whole IDLE counts as one) fail it, and the watcher
    /// reconnects later.
    pub const WATCH: Self = Self {
        max_literal: 64 * 1024,
        max_response: 64 * 1024,
        max_command_bytes: 1024 * 1024,
        max_command_responses: 10_000,
    };
    /// For `UID FETCH <uid> (BODY.PEEK[])` with bodies of at most `max_body` bytes
    /// (capped at [`MAX_RESPONSE`]).
    pub fn full_body(max_body: usize) -> Self {
        let max_body = max_body.min(MAX_RESPONSE);
        // The literal plus the protocol text around it.
        let max_response = max_body.saturating_add(64 * 1024);
        Self {
            max_literal: max_body,
            max_response,
            max_command_bytes: max_response.saturating_add(MAX_COMMAND_BYTES),
            max_command_responses: MAX_COMMAND_RESPONSES,
        }
    }
}

/// One part of a command: plain text, or a string sent as a literal. Buffers are
/// zeroized on drop because commands can carry credentials.
#[derive(Clone)]
enum Part {
    Text(Zeroizing<Vec<u8>>),
    Literal(Zeroizing<Vec<u8>>),
}

/// A command without its tag. `Debug` shows only the command name.
#[derive(Clone, Default)]
pub(crate) struct Command {
    parts: Vec<Part>,
}

impl std::fmt::Debug for Command {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Command")
            .field("name", &self.name())
            .finish_non_exhaustive()
    }
}

impl Command {
    /// Starts a command with raw text (e.g. `UID FETCH 1:* (FLAGS)`).
    pub fn new(text: &str) -> Self {
        Self::default().text(text)
    }

    // Parts are never grown in place: a reallocation would leave an unzeroized copy.
    fn push_text(&mut self, bytes: &[u8]) {
        self.parts.push(Part::Text(Zeroizing::new(bytes.to_vec())));
    }

    fn wire_len(&self) -> usize {
        self.parts
            .iter()
            .map(|p| match p {
                Part::Text(t) => t.len(),
                Part::Literal(l) => l.len() + 24,
            })
            .sum()
    }

    /// Appends raw text.
    #[must_use]
    pub fn text(mut self, text: &str) -> Self {
        self.push_text(text.as_bytes());
        self
    }

    /// Appends an IMAP `astring` argument: a quoted string, or a literal when the
    /// value contains CR, LF, NUL or non-ASCII bytes.
    #[must_use]
    pub fn astring(mut self, value: &str) -> Self {
        if value
            .bytes()
            .all(|b| b.is_ascii() && b != b'\r' && b != b'\n' && b != 0)
        {
            let mut quoted: Zeroizing<Vec<u8>> =
                Zeroizing::new(Vec::with_capacity(value.len() * 2 + 2));
            quoted.push(b'"');
            for b in value.bytes() {
                if b == b'"' || b == b'\\' {
                    quoted.push(b'\\');
                }
                quoted.push(b);
            }
            quoted.push(b'"');
            self.push_text(&quoted);
        } else {
            self.parts
                .push(Part::Literal(Zeroizing::new(value.as_bytes().to_vec())));
        }
        self
    }

    /// Appends a literal (`{n}`, or `{n+}` with `LITERAL+`) holding `bytes`, e.g. the
    /// message of an `APPEND`.
    #[must_use]
    pub fn literal(mut self, bytes: &[u8]) -> Self {
        self.parts
            .push(Part::Literal(Zeroizing::new(bytes.to_vec())));
        self
    }

    /// The command name for logs, e.g. `LOGIN` or `UID FETCH`. Never arguments.
    fn name(&self) -> String {
        let first = self.parts.iter().find_map(|p| match p {
            Part::Text(t) => Some(t.as_slice()),
            Part::Literal(_) => None,
        });
        let first = first.unwrap_or_default();
        let mut words = first
            .split(|&b| b == b' ')
            .filter(|w| !w.is_empty())
            .map(|w| String::from_utf8_lossy(w).to_ascii_uppercase());
        match (words.next(), words.next()) {
            (Some(uid), Some(next)) if uid == "UID" => format!("UID {next}"),
            (Some(word), _) => word,
            _ => String::new(),
        }
    }
}

/// An untagged response handed to a command's handler.
pub(crate) enum Untagged<'a> {
    /// Parsed by `imap-proto`.
    Parsed(Response<'a>),
    /// A response `imap-proto` does not understand (e.g. `* ENABLED ...`). Raw bytes
    /// without the trailing CRLF.
    Raw(&'a [u8]),
}

/// The completion result of a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tagged {
    pub status: TaggedStatus,
    /// Capabilities from a `[CAPABILITY ...]` response code, if present.
    pub capabilities: Option<Vec<String>>,
    /// The response code's name, upper case (`AUTHENTICATIONFAILED` for
    /// `NO [AUTHENTICATIONFAILED] ...`), if the completion has one.
    pub code: Option<String>,
    /// Human-readable text (sanitised).
    pub text: String,
    /// A `[COPYUID ...]` response code (RFC 4315), if present and well formed.
    pub copy_uid: Option<CopyUid>,
    /// An `[APPENDUID <uidvalidity> <uid>]` response code (RFC 4315) naming
    /// exactly one message, if present and well formed: `(uidvalidity, uid)`.
    pub append_uid: Option<(u32, u32)>,
}

/// `(uidvalidity, uid)` of an `APPENDUID` code that names exactly one message
/// (one `APPEND` stores one message; a set or a UID of 0 is not used).
pub(crate) fn append_uid_of(code: &ResponseCode<'_>) -> Option<(u32, u32)> {
    match code {
        ResponseCode::AppendUid(validity, set) if *validity != 0 => match set.as_slice() {
            [UidSetMember::Uid(uid)] if *uid != 0 => Some((*validity, *uid)),
            _ => None,
        },
        _ => None,
    }
}

/// A `COPYUID` response code: where copied or moved messages landed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CopyUid {
    /// `UIDVALIDITY` of the target folder.
    pub uidvalidity: u32,
    /// `(source UID, new UID in the target)`, in the server's order.
    pub pairs: Vec<(u32, u32)>,
}

/// The most UIDs a `COPYUID` code may name; larger ones are ignored (the target
/// folder is then left for the next sync to fill in).
const MAX_COPYUID: usize = 100_000;

impl CopyUid {
    /// Builds the pairs from a parsed code. `None` if the two sets differ in length,
    /// name a UID of 0 or twice (in either set: two messages cannot have gone to
    /// one UID, and one message not to two), or expand past [`MAX_COPYUID`].
    pub(crate) fn from_sets(
        uidvalidity: u32,
        source: &[UidSetMember],
        target: &[UidSetMember],
    ) -> Option<Self> {
        let source = expand_uid_set(source)?;
        let target = expand_uid_set(target)?;
        if source.len() != target.len() || uidvalidity == 0 {
            return None;
        }
        let distinct = |uids: &[u32]| {
            let mut seen = std::collections::HashSet::with_capacity(uids.len());
            uids.iter().all(|u| seen.insert(*u))
        };
        if !distinct(&source) || !distinct(&target) {
            return None;
        }
        Some(Self {
            uidvalidity,
            pairs: source.into_iter().zip(target).collect(),
        })
    }

    /// The code in a parsed response code, if it is one.
    pub(crate) fn from_code(code: &ResponseCode<'_>) -> Option<Self> {
        match code {
            ResponseCode::CopyUid(validity, source, target) => {
                Self::from_sets(*validity, source, target)
            }
            _ => None,
        }
    }
}

/// The UIDs of a UID set, in order, or `None` if it names UID 0 or more than
/// [`MAX_COPYUID`] UIDs.
fn expand_uid_set(set: &[UidSetMember]) -> Option<Vec<u32>> {
    let mut out = Vec::new();
    for member in set {
        let (low, high) = match member {
            UidSetMember::Uid(uid) => (*uid, *uid),
            UidSetMember::UidRange(range) => {
                let (a, b) = (*range.start(), *range.end());
                (a.min(b), a.max(b))
            }
        };
        if low == 0 {
            return None;
        }
        let count = usize::try_from(high - low).ok()?.checked_add(1)?;
        if out.len().checked_add(count)? > MAX_COPYUID {
            return None;
        }
        out.extend(low..=high);
    }
    Some(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TaggedStatus {
    Ok,
    No,
    Bad,
}

impl Tagged {
    /// Turns `NO`/`BAD` into [`Error::CommandFailed`].
    pub fn ok_or_fail(self, command: &'static str) -> Result<Self> {
        match self.status {
            TaggedStatus::Ok => Ok(self),
            TaggedStatus::No | TaggedStatus::Bad => Err(Error::CommandFailed {
                command,
                code: self.code,
                reason: self.text,
            }),
        }
    }
}

pub(crate) fn capability_strings(caps: &[Capability<'_>]) -> Vec<String> {
    caps.iter()
        .map(|c| match c {
            Capability::Imap4rev1 => "IMAP4REV1".to_owned(),
            Capability::Auth(m) => format!("AUTH={}", m.to_ascii_uppercase()),
            Capability::Atom(a) => a.to_ascii_uppercase(),
        })
        .collect()
}

/// A framed IMAP connection over any byte stream.
pub(crate) struct Connection<S> {
    stream: BufReader<S>,
    next_tag: u32,
    read_timeout: Duration,
    command_timeout: Duration,
    /// Limits for the next commands (see [`Self::set_limits`]).
    limits: Limits,
    /// Deadline of the command (or bare response read) in progress.
    deadline: Option<Instant>,
    /// Bytes and responses received for the command in progress.
    command_bytes: usize,
    command_responses: usize,
    /// Set after an error that leaves the stream position unknown (a timeout, an
    /// oversized response). Later commands fail instead of reading leftovers.
    broken: bool,
}

impl<S> std::fmt::Debug for Connection<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection")
            .field("next_tag", &self.next_tag)
            .finish_non_exhaustive()
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Connection<S> {
    pub fn new(stream: S, read_timeout: Duration) -> Self {
        Self {
            stream: BufReader::new(stream),
            next_tag: 1,
            read_timeout,
            command_timeout: COMMAND_TIMEOUT,
            limits: Limits::DEFAULT,
            deadline: None,
            command_bytes: 0,
            command_responses: 0,
            broken: false,
        }
    }

    /// Shortens the per-command deadline (tests only).
    #[cfg(test)]
    pub fn set_command_timeout(&mut self, command_timeout: Duration) {
        self.command_timeout = command_timeout;
    }

    /// Sets the size limits for the following commands.
    pub fn set_limits(&mut self, limits: Limits) {
        self.limits = limits;
    }

    /// Returns the underlying stream. Fails if the server already sent data that has
    /// not been read: after `STARTTLS` that would be plaintext injected ahead of the
    /// TLS handshake.
    pub fn into_inner(self) -> Result<S> {
        if !self.stream.buffer().is_empty() {
            return Err(Error::Insecure(
                "server sent unexpected data before the TLS handshake".into(),
            ));
        }
        Ok(self.stream.into_inner())
    }

    /// Waits for data: at most the read timeout, and never past the command deadline.
    async fn fill(&mut self) -> Result<&[u8]> {
        let mut wait = Instant::now() + self.read_timeout;
        if let Some(deadline) = self.deadline {
            wait = wait.min(deadline);
        }
        let buf = timeout_at(wait, self.stream.fill_buf())
            .await
            .map_err(|_| Error::Timeout("waiting for the IMAP server"))?
            .map_err(|e| Error::io("reading from the IMAP server", &e))?;
        if buf.is_empty() {
            return Err(Error::Io {
                context: "reading from the IMAP server",
                message: "connection closed by the server".into(),
            });
        }
        Ok(buf)
    }

    async fn read_line_into(&mut self, out: &mut Vec<u8>) -> Result<()> {
        let start = out.len();
        loop {
            let buf = self.fill().await?;
            if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                out.extend_from_slice(&buf[..=pos]);
                self.stream.consume(pos + 1);
                return Ok(());
            }
            let n = buf.len();
            out.extend_from_slice(buf);
            self.stream.consume(n);
            if out.len() - start > MAX_LINE {
                return Err(Error::protocol("response line too long"));
            }
            // Refused as soon as it is too large, not once the line ends: under
            // tight limits ([`Limits::WATCH`]) no more than that is buffered.
            if out.len() > self.limits.max_response {
                return Err(Error::protocol("response too large"));
            }
        }
    }

    /// Reads a literal of `len` bytes into `out`. Memory grows only with the bytes
    /// actually received. Each read waits at most the read timeout, and every chunk
    /// that arrives extends the command deadline by its size divided by
    /// [`MIN_LITERAL_RATE`]: a server that announces a huge literal and then
    /// trickles it gains (almost) nothing.
    async fn read_literal(&mut self, out: &mut Vec<u8>, len: usize) -> Result<()> {
        let mut remaining = len;
        while remaining > 0 {
            let buf = self.fill().await?;
            let n = buf.len().min(remaining);
            out.extend_from_slice(&buf[..n]);
            self.stream.consume(n);
            remaining -= n;
            if let Some(deadline) = self.deadline.as_mut() {
                *deadline += rate_allowance(n);
            }
        }
        Ok(())
    }

    /// Reads one complete response (a line plus any literals it announces).
    ///
    /// Outside a command, the response gets its own deadline. A timeout or an
    /// oversized response marks the connection as unusable.
    pub async fn read_response(&mut self) -> Result<Vec<u8>> {
        let own_deadline = self.deadline.is_none();
        if own_deadline {
            self.deadline = Some(Instant::now() + self.command_timeout);
        }
        let result = self.read_response_inner().await;
        if own_deadline {
            self.deadline = None;
        }
        if result.is_err() {
            self.broken = true;
        }
        result
    }

    async fn read_response_inner(&mut self) -> Result<Vec<u8>> {
        let limits = self.limits;
        let mut out = Vec::new();
        loop {
            let line_start = out.len();
            self.read_line_into(&mut out).await?;
            if out.len() > limits.max_response {
                return Err(Error::protocol("response too large"));
            }
            let Some((open, len)) = trailing_literal(&out[line_start..]) else {
                break;
            };
            let open = line_start + open;
            // Some servers (GreenMail) omit the space between a section and its
            // literal: `BODY[TEXT]<0>{24}`. This position is protocol text, never
            // literal content, so inserting the space is safe.
            if open > 0 && matches!(out[open - 1], b']' | b'>') {
                out.insert(open, b' ');
            }
            if len > limits.max_literal || out.len().saturating_add(len) > limits.max_response {
                return Err(Error::protocol("response too large"));
            }
            self.read_literal(&mut out, len).await?;
        }
        self.command_bytes = self.command_bytes.saturating_add(out.len());
        self.command_responses = self.command_responses.saturating_add(1);
        if self.command_bytes > limits.max_command_bytes
            || self.command_responses > limits.max_command_responses
        {
            return Err(Error::protocol(
                "the server sent too much data in reply to one command",
            ));
        }
        Ok(out)
    }

    /// Sends bytes. Like a received literal, a large write (an `APPEND` message) gets
    /// the read timeout plus `len / MIN_LITERAL_RATE` seconds, added to the command
    /// deadline, instead of one fixed timeout for the whole transfer.
    async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        let allowance = rate_allowance(bytes.len());
        if let Some(deadline) = self.deadline.as_mut() {
            *deadline += allowance;
        }
        let mut until = Instant::now() + self.read_timeout + allowance;
        if let Some(deadline) = self.deadline {
            until = until.min(deadline);
        }
        let stream = self.stream.get_mut();
        let result = timeout_at(until, async {
            stream.write_all(bytes).await?;
            stream.flush().await
        })
        .await
        .map_err(|_| Error::Timeout("sending to the IMAP server"))
        .and_then(|r| r.map_err(|e| Error::io("sending to the IMAP server", &e)));
        if result.is_err() {
            self.broken = true;
        }
        result
    }

    /// Sends a command and reads responses until its tagged completion. Untagged
    /// responses go to `on_untagged`. `continuations` are sent, one per line, when the
    /// server asks for more with `+` (used by `AUTHENTICATE`).
    ///
    /// Literals use `LITERAL+` (`{n+}`) when `literal_plus` is set, otherwise the
    /// synchronising form (`{n}`, waiting for `+`).
    pub async fn run<F>(
        &mut self,
        command: &Command,
        literal_plus: bool,
        continuations: &[&[u8]],
        mut on_untagged: F,
    ) -> Result<Tagged>
    where
        F: FnMut(Untagged<'_>),
    {
        self.run_with_sink(command, literal_plus, continuations, |raw| {
            dispatch_untagged(&raw, &mut on_untagged);
        })
        .await
    }

    /// Like [`Self::run`], but untagged responses for which `keep` returns `true`
    /// are returned whole (owned, not copied) instead of going to `on_untagged`.
    /// Used for full message bodies, so the body is held in memory only once.
    pub async fn run_keeping<K, F>(
        &mut self,
        command: &Command,
        literal_plus: bool,
        mut keep: K,
        mut on_untagged: F,
    ) -> Result<(Tagged, Vec<Vec<u8>>)>
    where
        K: FnMut(&[u8]) -> bool,
        F: FnMut(Untagged<'_>),
    {
        let mut kept = Vec::new();
        let done = self
            .run_with_sink(command, literal_plus, &[], |raw| {
                if keep(&raw) {
                    kept.push(raw);
                } else {
                    dispatch_untagged(&raw, &mut on_untagged);
                }
            })
            .await?;
        Ok((done, kept))
    }

    async fn run_with_sink<F>(
        &mut self,
        command: &Command,
        literal_plus: bool,
        continuations: &[&[u8]],
        mut sink: F,
    ) -> Result<Tagged>
    where
        F: FnMut(Vec<u8>),
    {
        self.check_usable()?;
        self.command_bytes = 0;
        self.command_responses = 0;
        self.deadline = Some(Instant::now() + self.command_timeout);
        let result = self
            .run_inner(command, literal_plus, continuations, &mut sink)
            .await;
        self.deadline = None;
        result
    }

    async fn run_inner<F>(
        &mut self,
        command: &Command,
        literal_plus: bool,
        continuations: &[&[u8]],
        sink: &mut F,
    ) -> Result<Tagged>
    where
        F: FnMut(Vec<u8>),
    {
        let tag = self.new_tag();
        let name = command.name();
        tracing::trace!(tag = %tag, command = %name, "IMAP command");

        // The buffer may hold credentials: sized up front so it never reallocates, and
        // zeroized when dropped.
        let mut buf: Zeroizing<Vec<u8>> =
            Zeroizing::new(Vec::with_capacity(tag.len() + command.wire_len() + 8));
        buf.extend_from_slice(tag.as_bytes());
        buf.push(b' ');
        for part in &command.parts {
            match part {
                Part::Text(t) => buf.extend_from_slice(t),
                Part::Literal(data) => {
                    if literal_plus {
                        buf.extend_from_slice(format!("{{{}+}}\r\n", data.len()).as_bytes());
                    } else {
                        buf.extend_from_slice(format!("{{{}}}\r\n", data.len()).as_bytes());
                        self.write(&buf).await?;
                        buf.clear();
                        self.wait_for_continuation(&tag, sink).await?;
                    }
                    buf.extend_from_slice(data);
                }
            }
        }
        buf.extend_from_slice(b"\r\n");
        self.write(&buf).await?;
        drop(buf);

        let mut pending = continuations.iter();
        loop {
            let raw = self.read_response().await?;
            if raw.starts_with(b"+") {
                let Some(next) = pending.next() else {
                    return Err(Error::protocol("unexpected continuation request"));
                };
                self.write(&crlf_line(next)).await?;
                continue;
            }
            if let Some(done) = parse_tagged(&raw, &tag)? {
                return Ok(done);
            }
            sink(raw);
        }
    }

    async fn wait_for_continuation<F>(&mut self, tag: &str, sink: &mut F) -> Result<()>
    where
        F: FnMut(Vec<u8>),
    {
        loop {
            let raw = self.read_response().await?;
            if raw.starts_with(b"+") {
                return Ok(());
            }
            if let Some(done) = parse_tagged(&raw, tag)? {
                return Err(Error::CommandFailed {
                    command: "literal",
                    code: done.code,
                    reason: done.text,
                });
            }
            sink(raw);
        }
    }

    /// Fails once an earlier error left the stream position unknown.
    fn check_usable(&self) -> Result<()> {
        if self.broken {
            return Err(Error::Io {
                context: "using the IMAP connection",
                message: "the connection is unusable after an earlier error".into(),
            });
        }
        Ok(())
    }

    /// Marks the connection unusable (a read or write was cut off half-way).
    pub fn mark_broken(&mut self) {
        self.broken = true;
        self.deadline = None;
    }

    fn new_tag(&mut self) -> String {
        let tag = format!("W{}", self.next_tag);
        self.next_tag = self.next_tag.wrapping_add(1);
        tag
    }

    /// Starts `IDLE` (RFC 2177): sends it and waits for the server's
    /// continuation, at most `wait`. Untagged responses before it go to
    /// `on_untagged`. Returns the command's tag for [`Self::idle_done`]. The
    /// responses of the whole IDLE, until [`Self::idle_done`] has read its
    /// completion, count as those of one command against the [`Limits`].
    /// Not cancel safe: a caller that gives up on it must
    /// [`Self::mark_broken`].
    ///
    /// # Errors
    ///
    /// [`Error::CommandFailed`] when the server answers `IDLE` with `NO` or
    /// `BAD` instead; the usual read and write errors (a time-out after
    /// `wait` leaves the connection unusable).
    pub async fn idle_start<F>(&mut self, wait: Duration, mut on_untagged: F) -> Result<String>
    where
        F: FnMut(Untagged<'_>),
    {
        self.check_usable()?;
        self.command_bytes = 0;
        self.command_responses = 0;
        self.deadline = Some(Instant::now() + wait);
        let result = self.idle_start_inner(&mut on_untagged).await;
        self.deadline = None;
        if result.is_err() {
            self.broken = true;
        }
        result
    }

    async fn idle_start_inner<F>(&mut self, on_untagged: &mut F) -> Result<String>
    where
        F: FnMut(Untagged<'_>),
    {
        let tag = self.new_tag();
        tracing::trace!(tag = %tag, command = "IDLE", "IMAP command");
        self.write(format!("{tag} IDLE\r\n").as_bytes()).await?;
        loop {
            let raw = self.read_response().await?;
            if raw.starts_with(b"+") {
                return Ok(tag);
            }
            if let Some(done) = parse_tagged(&raw, &tag)? {
                return Err(Error::CommandFailed {
                    command: "IDLE",
                    code: done.code,
                    reason: done.text,
                });
            }
            dispatch_untagged(&raw, on_untagged);
        }
    }

    /// While idling: waits until the server sends something (`true`; read it
    /// with [`Self::read_response`]) or `until` passes (`false`). Consumes
    /// nothing, so it is cancel safe: giving up on it loses no data and
    /// leaves the connection usable.
    ///
    /// # Errors
    ///
    /// The connection was closed or a read failed (the connection is
    /// unusable afterwards).
    pub async fn idle_wait(&mut self, until: Instant) -> Result<bool> {
        self.check_usable()?;
        let waited = timeout_at(until, async {
            self.stream.fill_buf().await.map(<[u8]>::is_empty)
        })
        .await;
        match waited {
            Err(_) => Ok(false),
            Ok(Err(e)) => {
                self.broken = true;
                Err(Error::io("reading from the IMAP server", &e))
            }
            Ok(Ok(true)) => {
                self.broken = true;
                Err(Error::Io {
                    context: "reading from the IMAP server",
                    message: "connection closed by the server".into(),
                })
            }
            Ok(Ok(false)) => Ok(true),
        }
    }

    /// Ends `IDLE` with `DONE` and reads to the completion of the IDLE
    /// command `tag` (within the command deadline); untagged responses go to
    /// `on_untagged`.
    ///
    /// # Errors
    ///
    /// The usual read and write errors.
    pub async fn idle_done<F>(&mut self, tag: &str, mut on_untagged: F) -> Result<Tagged>
    where
        F: FnMut(Untagged<'_>),
    {
        self.check_usable()?;
        self.deadline = Some(Instant::now() + self.command_timeout);
        let result = self.idle_done_inner(tag, &mut on_untagged).await;
        self.deadline = None;
        if result.is_err() {
            self.broken = true;
        }
        result
    }

    async fn idle_done_inner<F>(&mut self, tag: &str, on_untagged: &mut F) -> Result<Tagged>
    where
        F: FnMut(Untagged<'_>),
    {
        self.write(b"DONE\r\n").await?;
        loop {
            let raw = self.read_response().await?;
            if raw.starts_with(b"+") {
                self.broken = true;
                return Err(Error::protocol("unexpected continuation request"));
            }
            if let Some(done) = parse_tagged(&raw, tag)? {
                return Ok(done);
            }
            dispatch_untagged(&raw, on_untagged);
        }
    }
}

/// A continuation line plus CRLF, allocated once at its final size: growing it would
/// leave an unzeroized copy of the (credential-carrying) line behind.
fn crlf_line(line: &[u8]) -> Zeroizing<Vec<u8>> {
    let mut out: Zeroizing<Vec<u8>> = Zeroizing::new(Vec::with_capacity(line.len() + 2));
    out.extend_from_slice(line);
    out.extend_from_slice(b"\r\n");
    out
}

/// Whether `raw` nests parentheses deeper than `limit`, outside quoted strings and
/// literals.
pub(crate) fn exceeds_nesting(raw: &[u8], limit: usize) -> bool {
    let mut depth = 0usize;
    let mut i = 0;
    while i < raw.len() {
        if let Some(next) = skip_opaque(raw, i) {
            i = next;
            continue;
        }
        match raw[i] {
            b'(' => {
                depth += 1;
                if depth > limit {
                    return true;
                }
            }
            b')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    false
}

/// The `UID` item of a raw `FETCH` response (at the top level of its attribute list),
/// found without parsing the rest. `Err` if the response carries more than one
/// `UID` item, or one that is not a number: which one counts would be ambiguous, so
/// such a response is never trusted.
pub(crate) fn top_level_uid(raw: &[u8]) -> Result<Option<u32>> {
    let mut depth = 0usize;
    let mut i = 0;
    let mut found = None;
    while i < raw.len() {
        if let Some(next) = skip_opaque(raw, i) {
            i = next;
            continue;
        }
        match raw[i] {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ if depth == 1
                && i > 0
                && matches!(raw[i - 1], b'(' | b' ')
                && raw
                    .get(i..i + 4)
                    .is_some_and(|w| w.eq_ignore_ascii_case(b"UID ")) =>
            {
                let rest = &raw[i + 4..];
                let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
                let uid: u32 = std::str::from_utf8(&rest[..digits])
                    .ok()
                    .and_then(|d| d.parse().ok())
                    .ok_or_else(|| Error::protocol("FETCH response with an invalid UID"))?;
                if found.replace(uid).is_some() {
                    return Err(duplicate_uid());
                }
                i += 4 + digits;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    Ok(found)
}

/// The error for a `FETCH` response that carries more than one `UID`.
pub(crate) fn duplicate_uid() -> Error {
    Error::protocol("FETCH response with more than one UID")
}

/// If a quoted string or a literal starts at `i`, the index just after it.
fn skip_opaque(raw: &[u8], i: usize) -> Option<usize> {
    match raw[i] {
        b'"' => {
            let mut j = i + 1;
            while j < raw.len() && raw[j] != b'"' {
                j += if raw[j] == b'\\' { 2 } else { 1 };
            }
            Some((j + 1).min(raw.len()))
        }
        b'{' => literal_end(raw, i),
        _ => None,
    }
}

/// If a literal announcement `{n}` CRLF starts at `open`, the index after its data.
fn literal_end(raw: &[u8], open: usize) -> Option<usize> {
    let rest = &raw[open + 1..];
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 || digits > 12 {
        return None;
    }
    let mut after = &rest[digits..];
    after = after.strip_prefix(b"+").unwrap_or(after);
    after.strip_prefix(b"}\r\n")?;
    let len: usize = std::str::from_utf8(&rest[..digits]).ok()?.parse().ok()?;
    let data_start = raw.len() - after.len() + 3;
    Some(data_start.saturating_add(len).min(raw.len()))
}

/// Parses a response with `imap-proto`, unless it is nested deeper than
/// [`MAX_NESTING`] (the parser recurses per level).
pub(crate) fn parse_response(raw: &[u8]) -> Option<Response<'_>> {
    if exceeds_nesting(raw, MAX_NESTING) {
        // At most one warning a minute in the whole process: a hostile server
        // (an unattended watcher connection, for one) could send thousands.
        static LAST_WARNED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let last = LAST_WARNED.load(std::sync::atomic::Ordering::Relaxed);
        if now >= last.saturating_add(60)
            && LAST_WARNED
                .compare_exchange(
                    last,
                    now,
                    std::sync::atomic::Ordering::Relaxed,
                    std::sync::atomic::Ordering::Relaxed,
                )
                .is_ok()
        {
            tracing::warn!(len = raw.len(), "response nested too deeply; not parsed");
        } else {
            tracing::debug!(len = raw.len(), "response nested too deeply; not parsed");
        }
        return None;
    }
    Response::parse(raw).ok().map(|(_, r)| r)
}

fn dispatch_untagged<F>(raw: &[u8], on_untagged: &mut F)
where
    F: FnMut(Untagged<'_>),
{
    if let Some(response) = parse_response(raw) {
        on_untagged(Untagged::Parsed(response));
    } else {
        let trimmed = raw.strip_suffix(b"\r\n").unwrap_or(raw);
        tracing::debug!(
            len = raw.len(),
            "untagged response not understood by the parser"
        );
        on_untagged(Untagged::Raw(trimmed));
    }
}

/// Parses `raw` as the tagged completion for `tag`, or returns `None` if it is not.
pub(crate) fn parse_tagged(raw: &[u8], tag: &str) -> Result<Option<Tagged>> {
    let Some(rest) = raw
        .strip_prefix(tag.as_bytes())
        .and_then(|r| r.strip_prefix(b" "))
    else {
        return Ok(None);
    };
    if let Some(Response::Done {
        status, outcome, ..
    }) = parse_response(raw)
    {
        let status = match status {
            Status::Ok => TaggedStatus::Ok,
            Status::No => TaggedStatus::No,
            Status::Bad | Status::PreAuth | Status::Bye => TaggedStatus::Bad,
        };
        let capabilities = match &outcome.code {
            Some(ResponseCode::Capabilities(c)) => Some(capability_strings(c)),
            _ => None,
        };
        let text = server_text(outcome.information.as_deref().unwrap_or(""));
        let copy_uid = outcome.code.as_ref().and_then(CopyUid::from_code);
        let append_uid = outcome.code.as_ref().and_then(append_uid_of);
        return Ok(Some(Tagged {
            status,
            capabilities,
            code: response_code(rest),
            text,
            copy_uid,
            append_uid,
        }));
    }
    // Fall back to the status word for completions the parser rejects.
    let text = String::from_utf8_lossy(rest);
    let mut words = text.splitn(2, ' ');
    let status = match words.next().map(str::to_ascii_uppercase).as_deref() {
        Some("OK") => TaggedStatus::Ok,
        Some("NO") => TaggedStatus::No,
        Some("BAD") => TaggedStatus::Bad,
        _ => return Err(Error::protocol("malformed tagged response")),
    };
    Ok(Some(Tagged {
        status,
        capabilities: None,
        code: response_code(rest),
        text: server_text(words.next().unwrap_or("")),
        copy_uid: None,
        append_uid: None,
    }))
}

/// The name of the response code in a completion after its tag (`NO [UNAVAILABLE]
/// text` gives `UNAVAILABLE`), upper case and at most 64 characters, if there is one.
fn response_code(rest: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(rest);
    let after_status = text.split_once(' ')?.1.trim_start();
    let inner = after_status.strip_prefix('[')?;
    let name: String = inner
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '.')
        .take(64)
        .collect();
    (!name.is_empty()).then(|| name.to_ascii_uppercase())
}

/// If the line ends with a literal announcement `{n}` (CRLF terminated), returns the
/// position of the `{` and n.
fn trailing_literal(line: &[u8]) -> Option<(usize, usize)> {
    let line = line
        .strip_suffix(b"\r\n")
        .or_else(|| line.strip_suffix(b"\n"))?;
    let line = line.strip_suffix(b"}")?;
    let open = line.iter().rposition(|&b| b == b'{')?;
    let digits = &line[open + 1..];
    if digits.is_empty() || digits.len() > 12 || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some((open, std::str::from_utf8(digits).ok()?.parse().ok()?))
}

#[cfg(test)]
fn trailing_literal_len(line: &[u8]) -> Option<usize> {
    trailing_literal(line).map(|(_, len)| len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_announcements() {
        assert_eq!(
            trailing_literal_len(b"* 1 FETCH (BODY[] {12}\r\n"),
            Some(12)
        );
        assert_eq!(trailing_literal_len(b"* OK done\r\n"), None);
        assert_eq!(trailing_literal_len(b"* OK {x}\r\n"), None);
        assert_eq!(trailing_literal_len(b"* OK {}\r\n"), None);
    }

    /// A COPYUID that maps two messages to one UID (or one message to two) cannot
    /// be true and is ignored, like a malformed one.
    #[test]
    fn copyuid_with_repeated_uids_is_ignored() {
        let parse = |raw: &'static [u8]| {
            let t = parse_tagged(raw, "W1").unwrap().unwrap();
            t.copy_uid.map(|c| c.pairs)
        };
        assert_eq!(
            parse(b"W1 OK [COPYUID 7 1:2 10:11] done\r\n"),
            Some(vec![(1, 10), (2, 11)])
        );
        assert_eq!(parse(b"W1 OK [COPYUID 7 1:2 10,10] done\r\n"), None);
        assert_eq!(parse(b"W1 OK [COPYUID 7 1,1 10:11] done\r\n"), None);
        assert_eq!(parse(b"W1 OK [COPYUID 7 1:4 10,11:12,11] done\r\n"), None);
    }

    #[test]
    fn command_names_hide_arguments() {
        let login = Command::new("LOGIN ")
            .astring("user")
            .text(" ")
            .astring("secret");
        assert_eq!(login.name(), "LOGIN");
        assert!(!format!("{login:?}").contains("secret"));
        assert_eq!(Command::new("uid fetch 1:* (FLAGS)").name(), "UID FETCH");
    }

    #[test]
    fn tagged_parsing() {
        let t = parse_tagged(b"W1 OK [CAPABILITY IMAP4rev1 IDLE] Logged in\r\n", "W1")
            .unwrap()
            .unwrap();
        assert_eq!(t.status, TaggedStatus::Ok);
        assert_eq!(
            t.capabilities,
            Some(vec!["IMAP4REV1".to_owned(), "IDLE".to_owned()])
        );
        assert_eq!(t.text, "Logged in");
        assert!(parse_tagged(b"W2 OK x\r\n", "W1").unwrap().is_none());
        let t = parse_tagged(b"W1 NO [AUTHENTICATIONFAILED] nope\r\n", "W1")
            .unwrap()
            .unwrap();
        assert_eq!(t.status, TaggedStatus::No);
        assert_eq!(t.code.as_deref(), Some("AUTHENTICATIONFAILED"));
        let t = parse_tagged(b"W1 no [unavailable] later\r\n", "W1")
            .unwrap()
            .unwrap();
        assert_eq!(t.code.as_deref(), Some("UNAVAILABLE"));
        let t = parse_tagged(b"W1 NO wrong\r\n", "W1").unwrap().unwrap();
        assert_eq!(t.code, None);
    }

    #[tokio::test]
    async fn reads_responses_with_literals() {
        let (client, mut server) = tokio::io::duplex(1024);
        server
            .write_all(b"* 1 FETCH (BODY[] {5}\r\nhello)\r\n* OK x\r\n")
            .await
            .unwrap();
        let mut conn = Connection::new(client, Duration::from_secs(5));
        assert_eq!(
            conn.read_response().await.unwrap(),
            b"* 1 FETCH (BODY[] {5}\r\nhello)\r\n"
        );
        assert_eq!(conn.read_response().await.unwrap(), b"* OK x\r\n");
    }

    #[tokio::test]
    async fn tolerates_missing_space_before_literal() {
        let (client, mut server) = tokio::io::duplex(1024);
        // GreenMail style; the literal itself contains "]{3}" which must stay as is.
        server
            .write_all(b"* 1 FETCH (UID 1 BODY[TEXT]<0>{9}\r\nab]{3}\r\nc)\r\n")
            .await
            .unwrap();
        let mut conn = Connection::new(client, Duration::from_secs(5));
        let raw = conn.read_response().await.unwrap();
        assert_eq!(
            raw,
            b"* 1 FETCH (UID 1 BODY[TEXT]<0> {9}\r\nab]{3}\r\nc)\r\n"
        );
        assert!(Response::parse(&raw).is_ok());
    }

    #[test]
    fn nesting_is_measured_outside_strings_and_literals() {
        let deep = |n: usize| format!("* 1 FETCH (X {}{})", "(".repeat(n), ")".repeat(n));
        assert!(!exceeds_nesting(deep(10).as_bytes(), 11));
        assert!(exceeds_nesting(deep(11).as_bytes(), 11));
        let quoted = format!("* 1 FETCH (X \"{}\\\"(\")", "(".repeat(100));
        assert!(!exceeds_nesting(quoted.as_bytes(), 2));
        let literal = format!("* 1 FETCH (X {{100}}\r\n{})", "(".repeat(100));
        assert!(!exceeds_nesting(literal.as_bytes(), 2));
        assert!(parse_response(deep(MAX_NESTING + 5).as_bytes()).is_none());
        assert!(parse_response(b"* 1 FETCH (UID 3 FLAGS (\\Seen))\r\n").is_some());
    }

    #[test]
    fn finds_the_uid_of_unparsed_fetch_responses() {
        assert_eq!(
            top_level_uid(b"* 3 FETCH (FLAGS (UID 9) BODY[] {6}\r\n UID 8 UID 42 X ((("),
            Ok(Some(42))
        );
        assert_eq!(top_level_uid(b"* 3 FETCH (UID 7)"), Ok(Some(7)));
        assert_eq!(top_level_uid(b"* 3 FETCH (X \" UID 5\")"), Ok(None));
    }

    /// Finding 7 (second review): a second top-level `UID` makes the response
    /// ambiguous; it is rejected instead of picking one.
    #[test]
    fn a_second_uid_is_rejected() {
        assert_eq!(
            top_level_uid(b"* 1 FETCH (UID 5 FLAGS () UID 4000000000 X (((("),
            Err(duplicate_uid())
        );
        assert!(top_level_uid(b"* 1 FETCH (UID x)").is_err());
    }

    /// Finding 9: the continuation line (base64 credentials for `AUTHENTICATE`) is
    /// allocated once; appending CRLF to an exact-size copy reallocated it and freed
    /// the old buffer without zeroizing it.
    #[test]
    fn continuation_lines_never_reallocate() {
        let secret = b"AGFkYQBodW50ZXIy";
        let line = crlf_line(secret);
        assert_eq!(&line[..], b"AGFkYQBodW50ZXIy\r\n");
        assert_eq!(line.capacity(), secret.len() + 2);
    }

    // The timing tests below run on Tokio's paused clock: sleeps and timeouts
    // advance virtual time, so they neither take real time nor depend on the load
    // of the machine.

    /// Finding 7: a server trickling one byte at a time stays within the read
    /// timeout forever; the command deadline must end it.
    #[tokio::test(start_paused = true)]
    async fn trickling_server_hits_the_command_deadline() {
        let (client, mut server) = tokio::io::duplex(1024);
        tokio::spawn(async move {
            let _ = server.write_all(b"* OK ").await;
            for _ in 0..200 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                if server.write_all(b"a").await.is_err() {
                    break;
                }
            }
        });
        let mut conn = Connection::new(client, Duration::from_millis(500));
        conn.set_command_timeout(Duration::from_millis(1500));
        let started = Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            conn.run(&Command::new("NOOP"), false, &[], |_| {}),
        )
        .await
        .expect("the command deadline did not end the command");
        assert!(matches!(result, Err(Error::Timeout(_))), "{result:?}");
        assert!(started.elapsed() < Duration::from_secs(2));
        // The stream position is unknown now: the connection refuses further use.
        let again = conn.run(&Command::new("NOOP"), false, &[], |_| {}).await;
        assert!(matches!(again, Err(Error::Io { .. })), "{again:?}");
    }

    /// Finding 5 (second review): announcing a huge literal used to extend the
    /// command deadline by its full transfer allowance at once (`{268000000}` bought
    /// over two hours), so a trickle kept the command alive. Only bytes that arrive
    /// extend it now.
    #[tokio::test(start_paused = true)]
    async fn announced_literal_size_buys_no_time() {
        let (client, mut server) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            let _ = server
                .write_all(b"* 1 FETCH (UID 1 BODY[] {268000000}\r\n")
                .await;
            loop {
                // Within the read timeout every time, but far below the rate.
                tokio::time::sleep(Duration::from_secs(50)).await;
                if server.write_all(&[b'x'; 1024]).await.is_err() {
                    break;
                }
            }
        });
        let mut conn = Connection::new(client, Duration::from_secs(60));
        conn.set_limits(Limits::full_body(MAX_RESPONSE));
        let started = Instant::now();
        let result = tokio::time::timeout(
            Duration::from_hours(24),
            conn.run(
                &Command::new("UID FETCH 1 (BODY.PEEK[])"),
                false,
                &[],
                |_| {},
            ),
        )
        .await
        .expect("the command never ended");
        assert!(matches!(result, Err(Error::Timeout(_))), "{result:?}");
        let took = started.elapsed();
        assert!(
            took < COMMAND_TIMEOUT + Duration::from_secs(60),
            "the trickle kept the command alive for {took:?}"
        );
    }

    /// Finding 7: a literal that takes longer than one read timeout but keeps
    /// arriving is not cut off.
    #[tokio::test(start_paused = true)]
    async fn slow_literal_completes_while_it_makes_progress() {
        const LEN: usize = 64 * 1024;
        let (client, mut server) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            server
                .write_all(format!("* 1 FETCH (UID 1 BODY[] {{{LEN}}}\r\n").as_bytes())
                .await
                .unwrap();
            for _ in 0..8 {
                tokio::time::sleep(Duration::from_millis(120)).await;
                server.write_all(&[b'x'; LEN / 8]).await.unwrap();
            }
            server.write_all(b")\r\n").await.unwrap();
        });
        let mut conn = Connection::new(client, Duration::from_millis(400));
        conn.set_limits(Limits::full_body(MAX_RESPONSE));
        let raw = conn.read_response().await.unwrap();
        assert!(raw.ends_with(b"x)\r\n"));
        assert_eq!(raw.len(), LEN + 36);
    }

    /// A full body larger than the configured maximum is refused before it is read.
    #[tokio::test]
    async fn full_body_limit_is_configurable() {
        let (client, mut server) = tokio::io::duplex(1024);
        server
            .write_all(b"* 1 FETCH (UID 1 BODY[] {2048}\r\n")
            .await
            .unwrap();
        let mut conn = Connection::new(client, Duration::from_secs(5));
        conn.set_limits(Limits::full_body(1024));
        assert_eq!(
            conn.read_response().await.unwrap_err(),
            Error::protocol("response too large")
        );
    }

    /// Finding 7 for writes: an `APPEND` literal that takes longer than one read
    /// timeout to send, because the server reads slowly but steadily, is not cut
    /// off.
    #[tokio::test(start_paused = true)]
    async fn slow_append_completes_while_it_makes_progress() {
        const LEN: usize = 64 * 1024;
        let (client, server) = tokio::io::duplex(16 * 1024);
        tokio::spawn(async move {
            let mut server = BufReader::new(server);
            let mut line = Vec::new();
            server.read_until(b'\n', &mut line).await.unwrap();
            let mut left = LEN + 2;
            let mut chunk = vec![0u8; 8 * 1024];
            while left > 0 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let n = tokio::io::AsyncReadExt::read(&mut server, &mut chunk[..left.min(8192)])
                    .await
                    .unwrap();
                left -= n;
            }
            server
                .get_mut()
                .write_all(b"W1 OK appended\r\n")
                .await
                .unwrap();
        });
        let mut conn = Connection::new(client, Duration::from_millis(400));
        let cmd = Command::new("APPEND \"Sent\" () ").literal(&vec![b'x'; LEN]);
        let done = conn.run(&cmd, true, &[], |_| {}).await.unwrap();
        assert_eq!(done.status, TaggedStatus::Ok);
    }

    /// Finding 3: a literal announcement is checked against the limits before any
    /// memory is reserved; large literals are only accepted for full bodies.
    #[tokio::test]
    async fn oversized_literals_are_refused_before_reading() {
        let (client, mut server) = tokio::io::duplex(1024);
        server
            .write_all(b"* 1 FETCH (UID 1 BODY[HEADER] {200000000}\r\nabc")
            .await
            .unwrap();
        let mut conn = Connection::new(client, Duration::from_secs(5));
        let err = conn.read_response().await.unwrap_err();
        assert_eq!(err, Error::protocol("response too large"));
        let (client, mut server) = tokio::io::duplex(1024);
        server
            .write_all(format!("* 1 FETCH (BODY[] {{{}}}\r\n", MAX_LITERAL + 1).as_bytes())
            .await
            .unwrap();
        let mut conn = Connection::new(client, Duration::from_secs(5));
        assert!(conn.read_response().await.is_err());
    }

    /// Finding 3: a command may only receive a bounded number of responses.
    #[tokio::test(start_paused = true)]
    async fn response_count_per_command_is_bounded() {
        let (client, mut server) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            let mut flood = "* 1 EXISTS\r\n".repeat(50);
            flood.push_str("W1 OK done\r\n");
            let _ = server.write_all(flood.as_bytes()).await;
            tokio::time::sleep(Duration::from_secs(2)).await;
        });
        let mut conn = Connection::new(client, Duration::from_secs(5));
        conn.set_limits(Limits {
            max_command_responses: 10,
            ..Limits::DEFAULT
        });
        let mut seen = 0;
        let result = conn
            .run(&Command::new("NOOP"), false, &[], |_| seen += 1)
            .await;
        assert!(matches!(result, Err(Error::Protocol(_))), "{result:?}");
        assert!(seen <= 10);
    }

    #[test]
    fn astring_quoting() {
        let cmd = Command::new("X ").astring("a\"b\\c");
        assert!(matches!(&cmd.parts[1], Part::Text(t) if t.as_slice() == b"\"a\\\"b\\\\c\""));
        let cmd = Command::new("X ").astring("pässword");
        assert!(matches!(&cmd.parts[1], Part::Literal(_)));
    }
}
