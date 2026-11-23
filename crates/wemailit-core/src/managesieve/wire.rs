//! ManageSieve wire format (RFC 5804 section 4): reading responses made of
//! atoms, quoted strings and literals, and writing commands.
//!
//! A server is untrusted. Every read is bounded in size and time:
//!
//! - a physical line is at most [`MAX_LINE`] bytes, a quoted string at most
//!   [`MAX_QUOTED`], an atom at most [`MAX_ATOM`];
//! - a literal is at most the command's literal limit (a script for
//!   `GETSCRIPT`, [`MAX_TEXT_LITERAL`] otherwise), and memory grows only with
//!   the bytes that actually arrive;
//! - one reply (all its lines) is at most a byte and a line budget;
//! - each wait for data is at most the read timeout, and a whole command at
//!   most its deadline.
//!
//! After any error that leaves the stream position unknown, the connection
//! is marked broken and every later command fails.
//!
//! Commands are never logged; only the command name is traced, so the
//! password cannot reach the logs.

use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::time::{timeout_at, Instant};
use zeroize::Zeroizing;

use crate::error::{Error, Result};

/// Longest physical line (up to CRLF, literals excluded).
pub(crate) const MAX_LINE: usize = 16 * 1024;
/// Longest quoted string. RFC 5804 allows 1024 octets; a little slack for
/// servers that send longer messages quoted.
pub(crate) const MAX_QUOTED: usize = 4 * 1024;
/// Longest atom.
pub(crate) const MAX_ATOM: usize = 256;
/// Largest literal that is not a script (a server message).
pub(crate) const MAX_TEXT_LITERAL: usize = 64 * 1024;
/// Most tokens on one response line.
const MAX_TOKENS: usize = 64;
/// Deepest parenthesis nesting (response codes).
const MAX_DEPTH: usize = 4;
/// Most response lines in reply to one command (`LISTSCRIPTS` of a mailbox
/// with many scripts is the longest).
pub(crate) const MAX_REPLY_LINES: usize = 2_000;
/// Most bytes in reply to one command, besides its literal limit.
const MAX_REPLY_OVERHEAD: usize = 512 * 1024;

/// One token of a response line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Token {
    /// An atom, e.g. `OK`, `ACTIVE`, `QUOTA/MAXSIZE`.
    Atom(String),
    /// A quoted string or a literal, raw bytes (escapes removed).
    Str(Vec<u8>),
    /// `(`
    Open,
    /// `)`
    Close,
}

/// A completed command's status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Ok,
    No,
    Bye,
}

/// The final line of a reply: `OK`, `NO` or `BYE`, an optional response code
/// and an optional human-readable string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Completion {
    pub status: Status,
    /// The response code's name, upper case (`QUOTA/MAXSIZE`, `WARNINGS`).
    pub code: Option<String>,
    /// The response code's string arguments (`SASL "…"`, `TAG "…"`).
    pub code_args: Vec<Vec<u8>>,
    /// The server's text, raw. Never displayed without [`super::server_message`].
    pub text: Option<Vec<u8>>,
}

/// A reply: the data lines before the completion, then the completion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reply {
    pub lines: Vec<Vec<Token>>,
    pub done: Completion,
}

/// Reads a completion from a token line, if it is one.
pub(crate) fn completion(tokens: &[Token]) -> Result<Option<Completion>> {
    let Some(Token::Atom(word)) = tokens.first() else {
        return Ok(None);
    };
    let status = match word.to_ascii_uppercase().as_str() {
        "OK" => Status::Ok,
        "NO" => Status::No,
        "BYE" => Status::Bye,
        _ => return Ok(None),
    };
    let bad = || Error::protocol("ManageSieve: malformed response");
    let mut rest = &tokens[1..];
    let mut code = None;
    let mut code_args = Vec::new();
    if rest.first() == Some(&Token::Open) {
        let Some(Token::Atom(name)) = rest.get(1) else {
            return Err(bad());
        };
        code = Some(name.to_ascii_uppercase());
        let mut depth = 1usize;
        let mut i = 2;
        while depth > 0 {
            match rest.get(i).ok_or_else(bad)? {
                Token::Open => depth += 1,
                Token::Close => depth -= 1,
                Token::Str(s) if depth == 1 => code_args.push(s.clone()),
                _ => {}
            }
            i += 1;
        }
        rest = &rest[i..];
    }
    let text = match rest {
        [] => None,
        [Token::Str(s)] => Some(s.clone()),
        _ => return Err(bad()),
    };
    Ok(Some(Completion {
        status,
        code,
        code_args,
        text,
    }))
}

/// A command being built. Its bytes are zeroized on drop (it can carry the
/// password). `Debug` shows only the command name.
pub(crate) struct Command {
    name: &'static str,
    bytes: Zeroizing<Vec<u8>>,
}

impl std::fmt::Debug for Command {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Command")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl Command {
    pub fn new(name: &'static str) -> Self {
        let mut bytes = Zeroizing::new(Vec::with_capacity(64));
        bytes.extend_from_slice(name.as_bytes());
        Self { name, bytes }
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    /// Reserves room so that appending never reallocates (a reallocation would
    /// leave an unzeroized copy of the password behind).
    pub fn with_capacity(name: &'static str, extra: usize) -> Self {
        let mut command = Self::new(name);
        command.bytes.reserve(extra + 32);
        command
    }

    /// Appends ` <number>`.
    #[must_use]
    pub fn number(mut self, n: u64) -> Self {
        self.bytes.push(b' ');
        self.bytes.extend_from_slice(n.to_string().as_bytes());
        self
    }

    /// Appends a string: quoted when it is short and safe, otherwise a
    /// non-synchronising literal `{n+}` (RFC 5804 has no other kind for the
    /// client).
    #[must_use]
    pub fn string(mut self, value: &[u8]) -> Self {
        self.bytes.push(b' ');
        let safe = value.len() <= 1024
            && !value.iter().any(|&b| b == b'\r' || b == b'\n' || b == 0)
            && std::str::from_utf8(value).is_ok();
        if safe {
            self.bytes.push(b'"');
            for &b in value {
                if b == b'"' || b == b'\\' {
                    self.bytes.push(b'\\');
                }
                self.bytes.push(b);
            }
            self.bytes.push(b'"');
        } else {
            self.literal_inner(value);
        }
        self
    }

    /// Appends a literal `{n+}` (scripts).
    #[must_use]
    pub fn literal(mut self, value: &[u8]) -> Self {
        self.bytes.push(b' ');
        self.literal_inner(value);
        self
    }

    fn literal_inner(&mut self, value: &[u8]) {
        self.bytes
            .extend_from_slice(format!("{{{}+}}\r\n", value.len()).as_bytes());
        self.bytes.extend_from_slice(value);
    }

    fn finish(mut self) -> Zeroizing<Vec<u8>> {
        self.bytes.extend_from_slice(b"\r\n");
        self.bytes
    }

    /// Tests: the bytes that would be sent.
    #[cfg(test)]
    pub fn finish_for_tests(self) -> Vec<u8> {
        self.finish().to_vec()
    }
}

/// A ManageSieve connection over any byte stream.
pub(crate) struct Connection<S> {
    stream: BufReader<S>,
    read_timeout: Duration,
    command_timeout: Duration,
    deadline: Option<Instant>,
    broken: bool,
}

impl<S> std::fmt::Debug for Connection<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection")
            .field("broken", &self.broken)
            .finish_non_exhaustive()
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Connection<S> {
    pub fn new(stream: S, read_timeout: Duration, command_timeout: Duration) -> Self {
        Self {
            stream: BufReader::new(stream),
            read_timeout,
            command_timeout,
            deadline: None,
            broken: false,
        }
    }

    /// Whether an earlier error left the connection unusable.
    pub fn is_broken(&self) -> bool {
        self.broken
    }

    /// Returns the stream. Fails if the server already sent data that was not
    /// read: after `STARTTLS` that would be plaintext injected ahead of TLS.
    pub fn into_inner(self) -> Result<S> {
        if !self.stream.buffer().is_empty() {
            return Err(Error::Insecure(
                "the ManageSieve server sent unexpected data before the TLS handshake".into(),
            ));
        }
        Ok(self.stream.into_inner())
    }

    fn check_usable(&self) -> Result<()> {
        if self.broken {
            return Err(Error::Io {
                context: "talking to the ManageSieve server",
                message: "the connection is unusable after an earlier error".into(),
            });
        }
        Ok(())
    }

    /// Sends `command` and reads its reply. `max_literal` bounds each literal
    /// in the reply (and, with [`MAX_REPLY_OVERHEAD`], the whole reply).
    ///
    /// The connection counts as broken from before the command is written
    /// until its completion has been parsed. If this future is dropped half
    /// way (a caller's timeout, a cancelled request), the rest of the reply
    /// is still on the wire, so the connection stays broken and the next
    /// command fails instead of reading that rest as its own reply.
    pub async fn run(&mut self, command: Command, max_literal: usize) -> Result<Reply> {
        self.exchange(command, max_literal, false).await
    }

    /// [`Self::run`] for `AUTHENTICATE`: a server challenge (a data line
    /// before the completion) is answered at once with the SASL cancel `"*"`,
    /// and the reply, challenge included, is returned when the completion
    /// follows.
    pub async fn run_sasl(&mut self, command: Command, max_literal: usize) -> Result<Reply> {
        self.exchange(command, max_literal, true).await
    }

    async fn exchange(
        &mut self,
        command: Command,
        max_literal: usize,
        cancel_challenge: bool,
    ) -> Result<Reply> {
        self.check_usable()?;
        if !self.stream.buffer().is_empty() {
            // Data nobody asked for: the stream is out of step.
            self.broken = true;
            return Err(Error::Io {
                context: "talking to the ManageSieve server",
                message: "the server sent data that was not asked for".into(),
            });
        }
        tracing::debug!(command = command.name(), "ManageSieve command");
        let name = command.name();
        let bytes = command.finish();
        // The deadline covers the whole exchange; a large script being sent
        // gets time for its size on top (at 32 KiB/s).
        let allowance = Duration::from_millis(u64::try_from(bytes.len() / 32).unwrap_or(u64::MAX));
        self.deadline = Some(Instant::now() + self.command_timeout + allowance);
        self.broken = true;
        self.write(&bytes, allowance).await?;
        let reply = self.read_reply_inner(max_literal, cancel_challenge).await?;
        self.deadline = None;
        if reply.done.status == Status::Bye {
            tracing::debug!(command = name, "ManageSieve server said BYE");
        } else {
            self.broken = false;
        }
        Ok(reply)
    }

    /// Reads a reply that was not asked for by a command (the greeting, the
    /// capabilities after `STARTTLS`). Broken, as [`Self::run`], until the
    /// completion is parsed.
    pub async fn read_reply(&mut self, max_literal: usize) -> Result<Reply> {
        self.check_usable()?;
        self.deadline = Some(Instant::now() + self.command_timeout);
        self.broken = true;
        let reply = self.read_reply_inner(max_literal, false).await?;
        self.deadline = None;
        self.broken = reply.done.status == Status::Bye;
        Ok(reply)
    }

    async fn write(&mut self, bytes: &[u8], allowance: Duration) -> Result<()> {
        let mut until = Instant::now() + self.read_timeout + allowance;
        if let Some(deadline) = self.deadline {
            until = until.min(deadline);
        }
        let stream = self.stream.get_mut();
        timeout_at(until, async {
            stream.write_all(bytes).await?;
            stream.flush().await
        })
        .await
        .map_err(|_| Error::Timeout("sending to the ManageSieve server"))?
        .map_err(|e| Error::io("sending to the ManageSieve server", &e))
    }

    async fn read_reply_inner(
        &mut self,
        max_literal: usize,
        cancel_challenge: bool,
    ) -> Result<Reply> {
        let budget = max_literal.saturating_add(MAX_REPLY_OVERHEAD);
        let mut used = 0usize;
        let mut lines = Vec::new();
        loop {
            let tokens = self.read_tokens(max_literal, &mut used, budget).await?;
            if let Some(done) = completion(&tokens)? {
                return Ok(Reply { lines, done });
            }
            lines.push(tokens);
            if cancel_challenge && lines.len() == 1 {
                // RFC 5804 2.1: the client cancels an exchange with "*"; the
                // server then answers NO.
                self.write(b"\"*\"\r\n", Duration::ZERO).await?;
            }
            if lines.len() > MAX_REPLY_LINES {
                return Err(Error::protocol(
                    "ManageSieve: the server sent too many lines in one reply",
                ));
            }
        }
    }

    /// Waits for data: at most the read timeout, never past the deadline.
    async fn fill(&mut self) -> Result<&[u8]> {
        let mut wait = Instant::now() + self.read_timeout;
        if let Some(deadline) = self.deadline {
            wait = wait.min(deadline);
        }
        let buf = timeout_at(wait, self.stream.fill_buf())
            .await
            .map_err(|_| Error::Timeout("waiting for the ManageSieve server"))?
            .map_err(|e| Error::io("reading from the ManageSieve server", &e))?;
        if buf.is_empty() {
            return Err(Error::Io {
                context: "reading from the ManageSieve server",
                message: "connection closed by the server".into(),
            });
        }
        Ok(buf)
    }

    /// One physical line including CRLF, at most [`MAX_LINE`] bytes.
    async fn read_line(&mut self, used: &mut usize, budget: usize) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            let buf = self.fill().await?;
            let (take, done) = match buf.iter().position(|&b| b == b'\n') {
                Some(pos) => (pos + 1, true),
                None => (buf.len(), false),
            };
            if out.len() + take > MAX_LINE {
                return Err(Error::protocol("ManageSieve: response line too long"));
            }
            out.extend_from_slice(&buf[..take]);
            self.stream.consume(take);
            *used = used.saturating_add(take);
            if *used > budget {
                return Err(too_much());
            }
            if done {
                if !out.ends_with(b"\r\n") {
                    return Err(Error::protocol("ManageSieve: line without CRLF"));
                }
                out.truncate(out.len() - 2);
                return Ok(out);
            }
        }
    }

    /// Exactly `len` bytes. The buffer grows with what arrives, not with what
    /// was announced.
    async fn read_exact(&mut self, len: usize, used: &mut usize, budget: usize) -> Result<Vec<u8>> {
        *used = used.saturating_add(len);
        if *used > budget {
            return Err(too_much());
        }
        let mut out = Vec::with_capacity(len.min(64 * 1024));
        while out.len() < len {
            let buf = self.fill().await?;
            let n = buf.len().min(len - out.len());
            out.extend_from_slice(&buf[..n]);
            self.stream.consume(n);
        }
        Ok(out)
    }

    /// One logical response line: physical lines joined by the literals that
    /// end them.
    async fn read_tokens(
        &mut self,
        max_literal: usize,
        used: &mut usize,
        budget: usize,
    ) -> Result<Vec<Token>> {
        let mut tokens = Vec::new();
        let mut depth = 0usize;
        loop {
            let line = self.read_line(used, budget).await?;
            let literal = tokenize(&line, &mut tokens, &mut depth)?;
            if tokens.len() > MAX_TOKENS {
                return Err(Error::protocol("ManageSieve: too many items in a response"));
            }
            let Some(len) = literal else {
                break;
            };
            if len > max_literal {
                return Err(Error::protocol(
                    "ManageSieve: the server announced a string larger than allowed",
                ));
            }
            let bytes = self.read_exact(len, used, budget).await?;
            tokens.push(Token::Str(bytes));
        }
        if depth != 0 {
            return Err(Error::protocol("ManageSieve: unbalanced parentheses"));
        }
        if tokens.is_empty() {
            return Err(Error::protocol("ManageSieve: empty response line"));
        }
        Ok(tokens)
    }
}

fn too_much() -> Error {
    Error::protocol("ManageSieve: the server sent too much data in reply to one command")
}

/// Tokenizes one physical line (without CRLF) onto `tokens`. Returns the
/// length of a literal that ends the line (`{n}` or `{n+}`), if any; its bytes
/// and the rest of the logical line follow.
pub(crate) fn tokenize(
    line: &[u8],
    tokens: &mut Vec<Token>,
    depth: &mut usize,
) -> Result<Option<usize>> {
    let bad = |why: &str| Error::protocol(format!("ManageSieve: {why}"));
    let mut i = 0;
    // A continuation line after a literal may start right away (`)` or a
    // space); everywhere else tokens are separated by single spaces.
    let mut need_space = false;
    while i < line.len() {
        let b = line[i];
        if b == b' ' {
            i += 1;
            need_space = false;
            continue;
        }
        if need_space && b != b')' {
            return Err(bad("missing space between items"));
        }
        match b {
            b'(' => {
                *depth += 1;
                if *depth > MAX_DEPTH {
                    return Err(bad("nesting too deep"));
                }
                tokens.push(Token::Open);
                i += 1;
                need_space = false;
            }
            b')' => {
                if *depth == 0 {
                    return Err(bad("unbalanced parentheses"));
                }
                *depth -= 1;
                tokens.push(Token::Close);
                i += 1;
                need_space = true;
            }
            b'"' => {
                let (value, end) = quoted_string(line, i + 1)?;
                i = end;
                tokens.push(Token::Str(value));
                need_space = true;
            }
            b'{' => {
                let rest = &line[i + 1..];
                let body = rest
                    .strip_suffix(b"}")
                    .ok_or_else(|| bad("a literal must end the line"))?;
                let digits = body.strip_suffix(b"+").unwrap_or(body);
                if digits.is_empty() || digits.len() > 10 || !digits.iter().all(u8::is_ascii_digit)
                {
                    return Err(bad("invalid literal length"));
                }
                let len: usize = std::str::from_utf8(digits)
                    .ok()
                    .and_then(|d| d.parse().ok())
                    .ok_or_else(|| bad("invalid literal length"))?;
                return Ok(Some(len));
            }
            _ => {
                let start = i;
                while i < line.len() && is_atom_char(line[i]) {
                    i += 1;
                }
                if i == start {
                    return Err(bad("unexpected character"));
                }
                if i - start > MAX_ATOM {
                    return Err(bad("atom too long"));
                }
                let atom = String::from_utf8_lossy(&line[start..i]).into_owned();
                tokens.push(Token::Atom(atom));
                need_space = true;
            }
        }
        if tokens.len() > MAX_TOKENS {
            return Err(bad("too many items in a response"));
        }
    }
    Ok(None)
}

/// A quoted string's content starting at `start` (after the opening quote):
/// the unescaped bytes and the index after the closing quote. Only `\"` and
/// `\\` are escapes; NUL, CR and LF are refused; the content must be UTF-8.
fn quoted_string(line: &[u8], start: usize) -> Result<(Vec<u8>, usize)> {
    let bad = |why: &str| Error::protocol(format!("ManageSieve: {why}"));
    let mut value = Vec::new();
    let mut i = start;
    loop {
        let Some(&c) = line.get(i) else {
            return Err(bad("unterminated quoted string"));
        };
        i += 1;
        match c {
            b'"' => break,
            b'\\' => match line.get(i) {
                Some(&e @ (b'"' | b'\\')) => {
                    value.push(e);
                    i += 1;
                }
                _ => return Err(bad("invalid escape in a quoted string")),
            },
            0 | b'\r' | b'\n' => return Err(bad("control character in a quoted string")),
            c => value.push(c),
        }
        if value.len() > MAX_QUOTED {
            return Err(bad("quoted string too long"));
        }
    }
    if std::str::from_utf8(&value).is_err() {
        return Err(bad("quoted string is not UTF-8"));
    }
    Ok((value, i))
}

/// Atom characters: printable ASCII except the specials.
fn is_atom_char(b: u8) -> bool {
    (0x21..0x7f).contains(&b) && !matches!(b, b'(' | b')' | b'{' | b'"' | b'\\' | b'%' | b'*')
}
