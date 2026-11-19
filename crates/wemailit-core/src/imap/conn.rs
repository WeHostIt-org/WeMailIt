//! IMAP wire framing: reading complete responses (including literals), writing
//! commands with tags and literals, and running a command to its tagged completion.
//!
//! Responses are parsed with `imap-proto`. Commands are never logged in full; only
//! the command name is traced, so credentials cannot reach the logs.

use std::time::Duration;

use imap_proto::{Capability, Response, ResponseCode, Status};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::time::timeout;
use zeroize::Zeroizing;

use crate::error::{server_text, Error, Result};

/// Largest single response accepted (a full message body is one response).
const MAX_RESPONSE: usize = 256 * 1024 * 1024;
/// Largest single line (without literals) accepted.
const MAX_LINE: usize = 16 * 1024 * 1024;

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
    /// Human-readable text (sanitised).
    pub text: String,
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
        }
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

    async fn fill(&mut self) -> Result<&[u8]> {
        let buf = timeout(self.read_timeout, self.stream.fill_buf())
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
        }
    }

    /// Reads one complete response (a line plus any literals it announces).
    pub async fn read_response(&mut self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            let line_start = out.len();
            self.read_line_into(&mut out).await?;
            let Some((open, len)) = trailing_literal(&out[line_start..]) else {
                return Ok(out);
            };
            let open = line_start + open;
            // Some servers (GreenMail) omit the space between a section and its
            // literal: `BODY[TEXT]<0>{24}`. This position is protocol text, never
            // literal content, so inserting the space is safe.
            if open > 0 && matches!(out[open - 1], b']' | b'>') {
                out.insert(open, b' ');
            }
            if out.len().saturating_add(len) > MAX_RESPONSE {
                return Err(Error::protocol("response too large"));
            }
            let start = out.len();
            out.resize(start + len, 0);
            timeout(self.read_timeout, self.stream.read_exact(&mut out[start..]))
                .await
                .map_err(|_| Error::Timeout("waiting for the IMAP server"))?
                .map_err(|e| Error::io("reading from the IMAP server", &e))?;
        }
    }

    async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        let stream = self.stream.get_mut();
        timeout(self.read_timeout, async {
            stream.write_all(bytes).await?;
            stream.flush().await
        })
        .await
        .map_err(|_| Error::Timeout("sending to the IMAP server"))?
        .map_err(|e| Error::io("sending to the IMAP server", &e))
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
        let tag = format!("W{}", self.next_tag);
        self.next_tag = self.next_tag.wrapping_add(1);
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
                        self.wait_for_continuation(&tag, &mut on_untagged).await?;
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
                let mut line: Zeroizing<Vec<u8>> = Zeroizing::new(next.to_vec());
                line.extend_from_slice(b"\r\n");
                self.write(&line).await?;
                continue;
            }
            if let Some(done) = parse_tagged(&raw, &tag)? {
                return Ok(done);
            }
            dispatch_untagged(&raw, &mut on_untagged);
        }
    }

    async fn wait_for_continuation<F>(&mut self, tag: &str, on_untagged: &mut F) -> Result<()>
    where
        F: FnMut(Untagged<'_>),
    {
        loop {
            let raw = self.read_response().await?;
            if raw.starts_with(b"+") {
                return Ok(());
            }
            if let Some(done) = parse_tagged(&raw, tag)? {
                return Err(Error::CommandFailed {
                    command: "literal",
                    reason: done.text,
                });
            }
            dispatch_untagged(&raw, on_untagged);
        }
    }
}

fn dispatch_untagged<F>(raw: &[u8], on_untagged: &mut F)
where
    F: FnMut(Untagged<'_>),
{
    if let Ok((_, response)) = Response::parse(raw) {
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
fn parse_tagged(raw: &[u8], tag: &str) -> Result<Option<Tagged>> {
    let Some(rest) = raw
        .strip_prefix(tag.as_bytes())
        .and_then(|r| r.strip_prefix(b" "))
    else {
        return Ok(None);
    };
    if let Ok((
        _,
        Response::Done {
            status, outcome, ..
        },
    )) = Response::parse(raw)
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
        return Ok(Some(Tagged {
            status,
            capabilities,
            text,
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
        text: server_text(words.next().unwrap_or("")),
    }))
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
    fn astring_quoting() {
        let cmd = Command::new("X ").astring("a\"b\\c");
        assert!(matches!(&cmd.parts[1], Part::Text(t) if t.as_slice() == b"\"a\\\"b\\\\c\""));
        let cmd = Command::new("X ").astring("pässword");
        assert!(matches!(&cmd.parts[1], Part::Literal(_)));
    }
}
