//! Sanitising HTML mail in a short-lived helper process (the containment
//! boundary around [`crate::html`]).
//!
//! The in-process limits of the sanitiser (the pre-filter, the bounded run, the
//! deadline and the budgets) are the first line of defence. They rest on a model
//! of what `ammonia` and `html5ever` allocate and how long they run, and every
//! review of that model found a cost it had missed. The helper process is the
//! backstop: a miss then costs one message shown as text, not the server.
//!
//! # How it runs
//!
//! With [`HtmlWorker::Process`], each sanitisation that is not remembered
//! starts the given program (the server starts its own executable with the
//! hidden `html-worker` subcommand), writes one request to its standard input
//! and reads one response from its standard output. The worker
//! ([`html_worker_main`]):
//!
//! 1. reads a fixed 20-byte preamble (magic, protocol version, memory limit,
//!    CPU seconds) and applies its limits **before** reading anything else:
//!    on Linux it first asks to be the kernel's preferred out-of-memory victim
//!    (`oom_score_adj` 1000), turns off every core dump mapping
//!    (`coredump_filter` 0) and makes itself non-dumpable (`PR_SET_DUMPABLE`
//!    0, which also stops a core dump to a piped `core_pattern`), none of them
//!    fatal if refused, then sets `RLIMIT_DATA` (the memory limit; since Linux
//!    4.7 it counts every private writable mapping, so `brk` and `mmap` heap
//!    growth and thread stacks alike), `RLIMIT_AS` (the memory limit plus
//!    [`ADDRESS_SPACE_HEADROOM`], a backstop for older kernels and for kernels
//!    booted with `ignore_rlimit_data`), `RLIMIT_CPU`, `RLIMIT_NOFILE` (16),
//!    `RLIMIT_FSIZE` (0) and `RLIMIT_CORE` (0); on every other platform the
//!    host's allocator limit (the server installs a capped global allocator
//!    there), so an allocation past the limit aborts the worker;
//! 2. starts its sanitising thread (8 MiB stack) before it has read any of the
//!    message, so that a thread that cannot start is never the message's
//!    doing;
//! 3. on that thread, reads one length-prefixed request frame (the HTML, the
//!    inline parts, the limits, the time left), checked by length and a
//!    trailing checksum, refuses anything after it, and runs the same
//!    [`crate::html::sanitize`] as in-process (image judging included, as it
//!    parses hostile bytes too), with all of its own checks;
//! 4. writes one response frame and exits with status 0.
//!
//! The parent ([`run`]) starts the worker (on a blocking thread: starting a
//! process takes tens of milliseconds on Windows) with a cleared environment
//! (on Windows only `SystemRoot`), a neutral working directory, standard input
//! and output piped and standard error discarded, `kill_on_drop`, and on
//! Windows inside a Job Object that kills it when the parent's handle closes
//! (so a crashed server leaves no worker behind). It writes the request
//! straight from the message's own buffers, kills and reaps the worker at the
//! deadline plus [`KILL_GRACE`], reads at most [`max_response_payload`] bytes,
//! and accepts a result only from a complete frame (magic, length, payload,
//! checksum, nothing after it) **and** exit status 0: a worker killed in the
//! middle of writing never yields a partial document. The response is checked
//! and decoded on a blocking thread.
//!
//! # Outcomes
//!
//! | What happened | Outcome |
//! |---|---|
//! | A complete frame and exit status 0 | the worker's own outcome |
//! | Killed at the deadline plus grace | [`HtmlProblem::TimedOut`] |
//! | Killed by a limit or a signal, crashed, any other non-zero exit, truncated, malformed or oversized response | [`HtmlProblem::TooComplex`] |
//! | Exit [`EXIT_BAD_REQUEST`] (protocol mismatch) or [`EXIT_FAILED`] (limits or the sanitising thread could not be set up) | an error ([`crate::ErrorCode::Busy`]), not remembered, logged at error level at most once a minute |
//! | The worker could not be started | the same |
//!
//! Exit statuses 2 and 3 are only ever written by the worker's own code
//! before it has read the message (or, for 2, when the request itself does not
//! decode, which only a parent of another version causes): they are faults of
//! the host (memory pressure, a transient `EAGAIN`, an executable replaced in
//! place), not of the message, and remembering them would hide a message that
//! displays fine for the cache's lifetime. A worker that dies by a signal
//! (on Linux an allocation past `RLIMIT_DATA` aborts with `SIGABRT`) or exits
//! with any other status is the message's outcome.
//!
//! The worker's output is trusted as sanitised HTML: it is the result of the
//! same code on the same input. Running that code in another process changes
//! nothing about whether its output is safe; it only bounds what a failure
//! costs. A worker that has been taken over (memory corruption in the parser)
//! could write anything, exactly as the same sanitiser in-process could; the
//! sandboxed frame and its content policy remain the second line of defence for
//! that case. What the parent does not trust is that the worker *finished*:
//! only a complete, checked frame from a worker that exited normally counts.

use std::borrow::Cow;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::engine::EngineLimits;
use crate::html::{HtmlLimits, HtmlProblem, SafeHtml};

/// How the engine runs the HTML sanitiser ([`crate::EngineOptions::html_worker`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum HtmlWorker {
    /// In the engine's own process, on a blocking thread. For tests and the
    /// desktop app, and for development only on a server: a cost the
    /// sanitiser's own limits miss is then paid by the whole process.
    #[default]
    InProcess,
    /// In a short-lived helper process started with this command for each
    /// sanitisation, with a memory limit and a wall-clock kill (see the module
    /// documentation).
    Process(WorkerCommand),
}

/// The program and arguments that start an HTML worker: a program whose
/// `main` calls [`html_worker_main`] and does nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerCommand {
    /// The executable.
    pub program: PathBuf,
    /// Its arguments (for the server: `html-worker`).
    pub args: Vec<OsString>,
}

impl WorkerCommand {
    /// A worker command of `program` with `args`.
    pub fn new(
        program: impl Into<PathBuf>,
        args: impl IntoIterator<Item = impl Into<OsString>>,
    ) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
        }
    }

    /// The running executable with `subcommand`: a host that is its own
    /// worker.
    ///
    /// On Linux this is `/proc/self/exe`, which always starts the image the
    /// server is running, even after the file it was started from has been
    /// replaced or removed (an upgrade in place): a new worker never meets an
    /// old server. If `/proc` is not mounted it falls back to
    /// [`std::env::current_exe`], the path the server was started from, as on
    /// every other platform; there, replacing the executable while the server
    /// runs makes new workers start the new file (which then refuses the old
    /// server's requests if the protocol changed, shown as `busy`, not
    /// remembered) until the server is restarted.
    ///
    /// # Errors
    ///
    /// When the path of the running executable cannot be found.
    pub fn current_exe(subcommand: &str) -> io::Result<Self> {
        #[cfg(target_os = "linux")]
        {
            let running = std::path::Path::new(LINUX_RUNNING_IMAGE);
            if running.exists() {
                return Ok(Self::new(running, [subcommand]));
            }
        }
        Ok(Self::new(std::env::current_exe()?, [subcommand]))
    }
}

/// The running process's own executable image on Linux: resolved by the
/// kernel at `exec` time in the process doing the `exec` (the server's own
/// child, still running the server's image), so it names the running image
/// even if its file was replaced.
#[cfg(target_os = "linux")]
pub const LINUX_RUNNING_IMAGE: &str = "/proc/self/exe";

/// What the sanitiser works on: the decoded HTML part and the message's inline
/// parts (Content-ID without angle brackets, decoded bytes) in message order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HtmlInput {
    /// The HTML part, decoded.
    pub html: String,
    /// Inline parts that `cid:` URLs may refer to.
    pub inline: Vec<(String, Vec<u8>)>,
    /// Pictures the engine fetched for the message's remote images (Load
    /// Images): an address of [`SafeHtml::remote_sources`] and the bytes
    /// fetched from it. Empty: every remote image stays blocked.
    pub remote: Vec<(String, Vec<u8>)>,
}

/// How long past the deadline the parent waits for a worker before it kills
/// it. The worker checks the deadline itself and normally answers
/// [`HtmlProblem::TimedOut`] before this.
pub const KILL_GRACE: Duration = Duration::from_secs(1);

/// Address space allowed on Linux on top of the memory limit (`RLIMIT_AS`):
/// the executable and libraries, stack reservations and allocator arenas
/// reserve address space they never fill. `RLIMIT_DATA` is the real bound.
pub const ADDRESS_SPACE_HEADROOM: u64 = 1024 * 1024 * 1024;

/// Stack of the worker's sanitising thread (in-process sanitisation runs on
/// the runtime's blocking threads, 2 MiB).
const WORKER_STACK: usize = 8 * 1024 * 1024;

/// Most open files of the worker on Linux (it needs its three standard
/// streams; a few spare for the C library).
#[cfg(target_os = "linux")]
const WORKER_FILES: u64 = 16;

/// Largest request payload, in bytes: more than the largest HTML part (16 MiB)
/// and images (64 MiB) any configuration allows, with room for Content-IDs.
pub const MAX_REQUEST_PAYLOAD: usize = 128 * 1024 * 1024;

/// The preamble's magic.
const REQUEST_MAGIC: [u8; 4] = *b"WMHq";
/// The response frame's magic.
const RESPONSE_MAGIC: [u8; 4] = *b"WMHr";
/// The protocol version in the preamble.
/// 2: the request carries fetched remote pictures, the response the remote
/// image counts and addresses (Load Images).
const PROTOCOL_VERSION: u32 = 2;
/// Magic, version, memory limit (u64), CPU seconds (u32).
const PREAMBLE_LEN: usize = 4 + 4 + 8 + 4;

/// Worker exit status: the response was written.
pub const EXIT_OK: u8 = 0;
/// Worker exit status: no valid request (wrong arguments, a terminal, empty or
/// malformed input, data after the request). Never caused by a message: the
/// parent maps it to `busy`, not remembered.
pub const EXIT_BAD_REQUEST: u8 = 2;
/// Worker exit status: the limits could not be applied, or the sanitising
/// thread could not start (both before any of the message is read). Never
/// caused by a message: the parent maps it to `busy`, not remembered.
pub const EXIT_FAILED: u8 = 3;
/// Worker exit status: the sanitising thread panicked outside the sanitiser's
/// own catch, or the response could not be written: possibly the message's
/// doing, so [`HtmlProblem::TooComplex`] like a crash.
pub const EXIT_SANITISER_FAILED: u8 = 4;

/// How often at most a fault of the helper process that is not a message's
/// (it cannot start, or exits [`EXIT_BAD_REQUEST`] or [`EXIT_FAILED`]) is
/// logged at error level; in between it is logged at debug level and counted.
pub const FAULT_LOG_INTERVAL: Duration = Duration::from_mins(1);

/// Bytes written to the worker's pipe per step, the checksum computed over
/// each before it is written, so that no step holds a runtime thread long.
const WRITE_CHUNK: usize = 64 * 1024;

/// Most bytes of a response payload the parent reads for these limits: far
/// more than any sanitised output (escaping, closing tags, link attributes
/// and embedded images), so only a misbehaving worker reaches it.
pub(crate) fn max_response_payload(limits: HtmlLimits) -> usize {
    limits
        .max_html_bytes
        .saturating_mul(16)
        .saturating_add(limits.max_images_total.saturating_mul(2))
        .saturating_add(limits.max_elements.saturating_mul(256))
        .saturating_add(1024 * 1024)
}

/// FNV-1a, computed piece by piece: the frames' integrity check (against
/// truncation and corruption, not against a worker that lies; see the module
/// documentation).
#[derive(Debug, Clone, Copy)]
struct Fnv(u64);

impl Fnv {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn update(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }
}

/// FNV-1a over `bytes`.
fn checksum(bytes: &[u8]) -> u64 {
    let mut sum = Fnv::new();
    sum.update(bytes);
    sum.0
}

// ------------------------------------------------------------------ encoding

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_bytes(out: &mut Vec<u8>, b: &[u8]) -> Option<()> {
    put_u32(out, u32::try_from(b.len()).ok()?);
    out.extend_from_slice(b);
    Some(())
}

fn to_u64(v: usize) -> u64 {
    u64::try_from(v).unwrap_or(u64::MAX)
}

/// A frame: `magic`, payload length (u32), payload, checksum (u64).
fn frame(magic: [u8; 4], payload: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(payload.len() + 16);
    out.extend_from_slice(&magic);
    put_bytes(&mut out, payload)?;
    put_u64(&mut out, checksum(payload));
    Some(out)
}

/// Reads a payload strictly: every read is bounds-checked and the whole
/// payload must be used.
struct Cursor<'a> {
    rest: &'a [u8],
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.rest.len() < n {
            return None;
        }
        let (head, tail) = self.rest.split_at(n);
        self.rest = tail;
        Some(head)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn usize(&mut self) -> Option<usize> {
        usize::try_from(self.u64()?).ok()
    }

    fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = usize::try_from(self.u32()?).ok()?;
        self.take(n)
    }

    fn string(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?.to_vec()).ok()
    }

    fn finished(&self) -> bool {
        self.rest.is_empty()
    }
}

/// One sanitisation request, as the worker reads it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Request {
    pub limits: HtmlLimits,
    /// Time left until the deadline when the parent wrote the request.
    pub remaining: Duration,
    pub input: HtmlInput,
}

/// A request payload as the pieces it is written from: small encoded fields
/// and the message's own HTML and inline parts, borrowed, so the parent never
/// copies the message to send it.
struct RequestPayload<'a> {
    /// Total length of the pieces (at most [`MAX_REQUEST_PAYLOAD`]).
    len: u32,
    pieces: Vec<Cow<'a, [u8]>>,
}

/// The payload of a request, or `None` when it would be larger than
/// [`MAX_REQUEST_PAYLOAD`].
fn request_payload(
    l: HtmlLimits,
    remaining: Duration,
    input: &HtmlInput,
) -> Option<RequestPayload<'_>> {
    let mut head = Vec::with_capacity(12 * 8 + 4);
    for v in [
        l.max_html_bytes,
        l.max_elements,
        l.max_depth,
        l.max_image_bytes,
        l.max_images_total,
        l.max_attributes,
        l.max_element_attributes,
        l.attribute_bytes_ratio,
        l.max_tree_steps,
        l.max_parse_errors,
    ] {
        put_u64(&mut head, to_u64(v));
    }
    put_u64(
        &mut head,
        u64::try_from(remaining.as_micros()).unwrap_or(u64::MAX),
    );
    put_u32(&mut head, u32::try_from(input.html.len()).ok()?);
    let mut pieces = Vec::with_capacity(4 + 2 * (input.inline.len() + input.remote.len()));
    pieces.push(Cow::Owned(head));
    pieces.push(Cow::Borrowed(input.html.as_bytes()));
    // The inline parts, then the remote pictures: each list a count, then
    // its key (Content-ID or address) and bytes.
    for list in [&input.inline, &input.remote] {
        pieces.push(Cow::Owned(
            u32::try_from(list.len()).ok()?.to_le_bytes().to_vec(),
        ));
        for (key, data) in list {
            let mut fields = Vec::with_capacity(key.len() + 8);
            put_bytes(&mut fields, key.as_bytes())?;
            put_u32(&mut fields, u32::try_from(data.len()).ok()?);
            pieces.push(Cow::Owned(fields));
            pieces.push(Cow::Borrowed(data.as_slice()));
        }
    }
    let len = pieces
        .iter()
        .try_fold(0usize, |sum, p| sum.checked_add(p.len()))?;
    if len > MAX_REQUEST_PAYLOAD {
        return None;
    }
    Some(RequestPayload {
        len: u32::try_from(len).ok()?,
        pieces,
    })
}

/// Writes what the parent sends: the preamble, then the request frame
/// (magic, length, the payload's pieces, checksum), straight from the pieces
/// in steps of [`WRITE_CHUNK`], the checksum computed as it goes.
async fn write_request<W: AsyncWrite + Unpin>(
    out: &mut W,
    preamble: &[u8; PREAMBLE_LEN],
    payload: &RequestPayload<'_>,
) -> io::Result<()> {
    out.write_all(preamble).await?;
    out.write_all(&REQUEST_MAGIC).await?;
    out.write_all(&payload.len.to_le_bytes()).await?;
    let mut sum = Fnv::new();
    for piece in &payload.pieces {
        for chunk in piece.chunks(WRITE_CHUNK) {
            sum.update(chunk);
            out.write_all(chunk).await?;
        }
    }
    out.write_all(&sum.0.to_le_bytes()).await
}

fn parse_request(payload: &[u8]) -> Option<Request> {
    let mut c = Cursor { rest: payload };
    let limits = HtmlLimits {
        max_html_bytes: c.usize()?,
        max_elements: c.usize()?,
        max_depth: c.usize()?,
        max_image_bytes: c.usize()?,
        max_images_total: c.usize()?,
        max_attributes: c.usize()?,
        max_element_attributes: c.usize()?,
        attribute_bytes_ratio: c.usize()?,
        max_tree_steps: c.usize()?,
        max_parse_errors: c.usize()?,
    };
    let remaining = Duration::from_micros(c.u64()?);
    let html = c.string()?;
    let mut list = || -> Option<Vec<(String, Vec<u8>)>> {
        let count = usize::try_from(c.u32()?).ok()?;
        let mut items = Vec::new();
        for _ in 0..count {
            let key = c.string()?;
            let data = c.bytes()?.to_vec();
            items.push((key, data));
        }
        Some(items)
    };
    let inline = list()?;
    let remote = list()?;
    c.finished().then_some(Request {
        limits,
        remaining,
        input: HtmlInput {
            html,
            inline,
            remote,
        },
    })
}

/// The preamble: read before the limits are applied, so fixed-size. (Public
/// for the server's containment tests, which start the test-only worker
/// themselves; nothing else needs it.)
#[doc(hidden)]
pub fn html_worker_preamble(memory: u64, cpu_seconds: u32) -> [u8; PREAMBLE_LEN] {
    let mut out = [0u8; PREAMBLE_LEN];
    out[..4].copy_from_slice(&REQUEST_MAGIC);
    out[4..8].copy_from_slice(&PROTOCOL_VERSION.to_le_bytes());
    out[8..16].copy_from_slice(&memory.to_le_bytes());
    out[16..20].copy_from_slice(&cpu_seconds.to_le_bytes());
    out
}

fn problem_code(p: HtmlProblem) -> u8 {
    match p {
        HtmlProblem::TooLarge => 0,
        HtmlProblem::TooComplex => 1,
        HtmlProblem::TimedOut => 2,
        HtmlProblem::Unsafe => 3,
    }
}

fn problem_of(code: u8) -> Option<HtmlProblem> {
    Some(match code {
        0 => HtmlProblem::TooLarge,
        1 => HtmlProblem::TooComplex,
        2 => HtmlProblem::TimedOut,
        3 => HtmlProblem::Unsafe,
        _ => return None,
    })
}

/// The response frame a worker writes for `result`. (Public for the test-only
/// misbehaving worker of the server's tests; nothing else needs it.)
#[doc(hidden)]
pub fn encode_html_response(result: &Result<SafeHtml, HtmlProblem>) -> Vec<u8> {
    let mut payload = Vec::new();
    match result {
        Err(problem) => {
            payload.push(0);
            payload.push(problem_code(*problem));
        }
        Ok(safe) => {
            payload.push(1);
            put_u32(&mut payload, safe.remote_images_blocked);
            put_u32(&mut payload, safe.images_removed);
            put_u32(&mut payload, safe.remote_images_loaded);
            put_u32(&mut payload, safe.remote_images_over_limit);
            let sources = safe
                .remote_sources
                .iter()
                .take(crate::html::MAX_REMOTE_PICTURES);
            put_u32(
                &mut payload,
                u32::try_from(sources.len()).unwrap_or(u32::MAX),
            );
            for source in sources {
                if put_bytes(&mut payload, source.address.as_bytes()).is_none() {
                    return encode_html_response(&Err(HtmlProblem::TooComplex));
                }
                put_u32(&mut payload, source.images);
            }
            if put_bytes(&mut payload, safe.html.as_bytes()).is_none() {
                // Over 4 GiB: cannot be framed (and is far past any limit).
                return encode_html_response(&Err(HtmlProblem::TooComplex));
            }
        }
    }
    frame(RESPONSE_MAGIC, &payload).unwrap_or_default()
}

/// The worker's result from everything it wrote: `None` unless `bytes` is
/// exactly one complete, well-formed response frame of at most `max_payload`
/// bytes of payload. Takes the buffer, so that the HTML is not copied out of
/// it (the parent holds one response at a time, not two).
pub(crate) fn decode_response(
    mut bytes: Vec<u8>,
    max_payload: usize,
) -> Option<Result<SafeHtml, HtmlProblem>> {
    // Magic and length.
    const HEAD: usize = 8;
    let mut c = Cursor { rest: &bytes };
    if c.take(4)? != RESPONSE_MAGIC {
        return None;
    }
    let len = usize::try_from(c.u32()?).ok()?;
    if len > max_payload {
        return None;
    }
    let payload = c.take(len)?;
    if c.u64()? != checksum(payload) || !c.finished() {
        return None;
    }
    let mut p = Cursor { rest: payload };
    let (mut safe, html) = match p.u8()? {
        0 => {
            let problem = problem_of(p.u8()?)?;
            return p.finished().then_some(Err(problem));
        }
        1 => {
            let remote_images_blocked = p.u32()?;
            let images_removed = p.u32()?;
            let remote_images_loaded = p.u32()?;
            let remote_images_over_limit = p.u32()?;
            let count = usize::try_from(p.u32()?).ok()?;
            if count > crate::html::MAX_REMOTE_PICTURES {
                return None;
            }
            let mut remote_sources = Vec::with_capacity(count);
            let mut listed = 0usize;
            for _ in 0..count {
                let address = String::from_utf8(p.bytes()?.to_vec()).ok()?;
                listed = listed.saturating_add(address.len());
                if address.len() > crate::html::MAX_HREF_BYTES
                    || listed > crate::html::MAX_REMOTE_SOURCE_BYTES
                {
                    return None;
                }
                let images = p.u32()?;
                remote_sources.push(crate::html::RemoteSource { address, images });
            }
            let html_len = p.bytes()?.len();
            if !p.finished() {
                return None;
            }
            // The HTML is the end of the payload.
            let end = HEAD + len;
            (
                SafeHtml {
                    html: String::new(),
                    remote_images_blocked,
                    images_removed,
                    remote_images_loaded,
                    remote_sources,
                    remote_images_over_limit,
                },
                end - html_len..end,
            )
        }
        _ => return None,
    };
    bytes.truncate(html.end);
    bytes.drain(..html.start);
    safe.html = String::from_utf8(bytes).ok()?;
    Some(Ok(safe))
}

// -------------------------------------------------------------- the worker

/// Reads the preamble from `stdin` and applies the limits it names (see the
/// module documentation): the first thing a worker does, before it reads the
/// request. `heap_limit` is the host's allocator limit, if it has one (it
/// returns whether the limit was set).
///
/// Public so that the test-only misbehaving worker of the server's tests runs
/// under the same limits as the real one; a host calls [`html_worker_main`].
///
/// # Errors
///
/// [`EXIT_BAD_REQUEST`] for a missing or wrong preamble, [`EXIT_FAILED`] when a
/// limit cannot be applied.
#[doc(hidden)]
pub fn html_worker_prepare(
    stdin: &mut impl Read,
    heap_limit: Option<&dyn Fn(u64) -> bool>,
) -> Result<(), u8> {
    prepare_with(stdin, |memory, cpu| apply_limits(memory, cpu, heap_limit))
}

/// [`html_worker_prepare`] with the limits applied by `limit` (unit tests,
/// which must not limit the test process itself, pass their own).
fn prepare_with(
    stdin: &mut impl Read,
    limit: impl FnOnce(u64, u64) -> io::Result<()>,
) -> Result<(), u8> {
    let mut pre = [0u8; PREAMBLE_LEN];
    stdin.read_exact(&mut pre).map_err(|_| EXIT_BAD_REQUEST)?;
    if pre[..4] != REQUEST_MAGIC || pre[4..8] != PROTOCOL_VERSION.to_le_bytes() {
        return Err(EXIT_BAD_REQUEST);
    }
    let memory = u64::from_le_bytes(pre[8..16].try_into().map_err(|_| EXIT_BAD_REQUEST)?);
    let cpu = u32::from_le_bytes(pre[16..20].try_into().map_err(|_| EXIT_BAD_REQUEST)?);
    if memory == 0 || cpu == 0 {
        return Err(EXIT_BAD_REQUEST);
    }
    limit(memory, u64::from(cpu)).map_err(|_| EXIT_FAILED)
}

/// The operating-system limits of the worker (Linux).
#[cfg(target_os = "linux")]
fn apply_limits(
    memory: u64,
    cpu_seconds: u64,
    heap_limit: Option<&dyn Fn(u64) -> bool>,
) -> io::Result<()> {
    use rlimit::Resource;
    harden();
    // Only ever lowers: a limit already below ours stays.
    let lower = |resource: Resource, soft: u64, hard: u64| -> io::Result<()> {
        let (_, current_hard) = resource.get()?;
        let hard = hard.min(current_hard);
        resource.set(soft.min(hard), hard)
    };
    lower(Resource::CORE, 0, 0)?;
    lower(Resource::FSIZE, 0, 0)?;
    lower(Resource::NOFILE, WORKER_FILES, WORKER_FILES)?;
    lower(Resource::CPU, cpu_seconds, cpu_seconds.saturating_add(1))?;
    let address_space = memory.saturating_add(ADDRESS_SPACE_HEADROOM);
    lower(Resource::AS, address_space, address_space)?;
    lower(Resource::DATA, memory, memory)?;
    if let Some(set) = heap_limit {
        if !set(memory) {
            return Err(io::Error::other("the allocator limit could not be set"));
        }
    }
    Ok(())
}

/// Linux, before any limit and before the request is read: makes the worker
/// the kernel's preferred out-of-memory victim (not the server), and keeps
/// its memory (which holds a private message) out of any core dump, also when
/// `core_pattern` pipes dumps to a crash handler (which `RLIMIT_CORE` does not
/// stop). Each step is best effort: a refusal leaves the memory and CPU limits
/// in force, and [`containment_report`] shows what took effect.
///
/// The order matters: once the process is non-dumpable its `/proc/self`
/// files belong to root, so the two writes come first.
#[cfg(target_os = "linux")]
fn harden() {
    let _ = std::fs::write("/proc/self/oom_score_adj", "1000");
    let _ = std::fs::write("/proc/self/coredump_filter", "0");
    let _ = rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable);
}

/// What the worker's Linux hardening ([`harden`]) left in force, one
/// `Name: value` line each (`Dumpable`, `OomScoreAdj`, `CoredumpFilter`);
/// empty on other platforms. For the containment tests (the test-only worker
/// reports it) and for diagnosing a host.
#[doc(hidden)]
pub fn containment_report() -> String {
    #[cfg(target_os = "linux")]
    {
        use rustix::process::DumpableBehavior;
        let read = |path: &str| {
            std::fs::read_to_string(path)
                .map_or_else(|e| format!("unreadable ({e})"), |s| s.trim().to_owned())
        };
        let dumpable = match rustix::process::dumpable_behavior() {
            Ok(DumpableBehavior::NotDumpable) => "0".to_owned(),
            Ok(DumpableBehavior::Dumpable) => "1".to_owned(),
            Ok(DumpableBehavior::DumpableReadableOnlyByRoot) => "2".to_owned(),
            Err(e) => format!("unknown ({e})"),
        };
        format!(
            "Dumpable: {dumpable}\nOomScoreAdj: {}\nCoredumpFilter: {}\n",
            read("/proc/self/oom_score_adj"),
            read("/proc/self/coredump_filter")
        )
    }
    #[cfg(not(target_os = "linux"))]
    String::new()
}

/// The limits of the worker (every other platform): the host's allocator
/// limit only; the parent's wall-clock kill applies everywhere.
#[cfg(not(target_os = "linux"))]
fn apply_limits(
    memory: u64,
    _cpu_seconds: u64,
    heap_limit: Option<&dyn Fn(u64) -> bool>,
) -> io::Result<()> {
    if let Some(set) = heap_limit {
        if !set(memory) {
            return Err(io::Error::other("the allocator limit could not be set"));
        }
    }
    Ok(())
}

/// How a worker on this platform is limited, for a host's start-up log;
/// `host_heap_limit` says whether the host passes an allocator limit to
/// [`html_worker_main`].
pub fn worker_memory_limit_kind(host_heap_limit: bool) -> &'static str {
    if cfg!(target_os = "linux") {
        "operating-system limits (RLIMIT_DATA, RLIMIT_AS, RLIMIT_CPU)"
    } else if host_heap_limit {
        "a capped allocator (no operating-system memory limit on this platform)"
    } else {
        "none on this platform (wall-clock kill only)"
    }
}

/// The whole of an HTML worker: reads one request from `stdin`, sanitises it
/// and writes one response to `stdout`. Returns the exit status
/// ([`EXIT_OK`], [`EXIT_BAD_REQUEST`], [`EXIT_FAILED`],
/// [`EXIT_SANITISER_FAILED`]).
///
/// A host's worker entry point calls this and nothing else: no configuration,
/// no logging, no database, no network. `heap_limit` sets the host's
/// allocator limit where it has one (see the module documentation). `stdin`
/// is read on the sanitising thread (so it must be `Send`: the server passes
/// [`std::io::stdin`], not its lock).
pub fn html_worker_main(
    stdin: impl Read + Send,
    stdout: impl Write,
    heap_limit: Option<&dyn Fn(u64) -> bool>,
) -> u8 {
    serve(stdin, stdout, |memory, cpu| {
        apply_limits(memory, cpu, heap_limit)
    })
}

/// [`html_worker_main`] with the limits applied by `limit`.
fn serve(
    mut stdin: impl Read + Send,
    mut stdout: impl Write,
    limit: impl FnOnce(u64, u64) -> io::Result<()>,
) -> u8 {
    if let Err(code) = prepare_with(&mut stdin, limit) {
        return code;
    }
    std::thread::scope(|scope| {
        // Started before any of the message is read: a thread that cannot
        // start (memory pressure, a transient EAGAIN) is never the message's
        // doing, and ends as `EXIT_FAILED` (busy, not remembered).
        let Ok(thread) = std::thread::Builder::new()
            .name("html-worker".into())
            .stack_size(WORKER_STACK)
            .spawn_scoped(scope, move || {
                let request = read_request(&mut stdin)?;
                let deadline = Instant::now() + request.remaining;
                let Request { limits, input, .. } = request;
                Some(crate::html::sanitize_with(
                    &input.html,
                    input.inline,
                    input.remote,
                    limits,
                    deadline,
                ))
            })
        else {
            return EXIT_FAILED;
        };
        let result = match thread.join() {
            Ok(Some(result)) => result,
            Ok(None) => return EXIT_BAD_REQUEST,
            // The sanitiser catches its own panics; one that gets past that
            // may be the message's doing.
            Err(_) => return EXIT_SANITISER_FAILED,
        };
        let response = encode_html_response(&result);
        drop(result);
        if stdout
            .write_all(&response)
            .and_then(|()| stdout.flush())
            .is_err()
        {
            return EXIT_SANITISER_FAILED;
        }
        EXIT_OK
    })
}

/// The request frame after the preamble, and nothing after it.
fn read_request(stdin: &mut impl Read) -> Option<Request> {
    let mut head = [0u8; 8];
    stdin.read_exact(&mut head).ok()?;
    if head[..4] != REQUEST_MAGIC {
        return None;
    }
    let len = usize::try_from(u32::from_le_bytes(head[4..8].try_into().ok()?)).ok()?;
    if len > MAX_REQUEST_PAYLOAD {
        return None;
    }
    let mut payload = vec![0u8; len];
    stdin.read_exact(&mut payload).ok()?;
    let mut sum = [0u8; 8];
    stdin.read_exact(&mut sum).ok()?;
    if u64::from_le_bytes(sum) != checksum(&payload) {
        return None;
    }
    let mut extra = [0u8; 1];
    if !matches!(stdin.read(&mut extra), Ok(0)) {
        return None;
    }
    parse_request(&payload)
}

// -------------------------------------------------------------- the parent

/// Rate-limits the error log of a fault that is not a message's: the first
/// one, then at most one per `interval`, at error level (with how many were
/// logged at debug level in between); the rest at debug level.
#[derive(Debug)]
struct FaultLog {
    last: Mutex<Option<Instant>>,
    since: AtomicU64,
}

impl FaultLog {
    const fn new() -> Self {
        Self {
            last: Mutex::new(None),
            since: AtomicU64::new(0),
        }
    }

    /// Whether a fault at `now` is logged at error level, with the number of
    /// faults since the last one that was.
    fn at_error(&self, now: Instant, interval: Duration) -> Option<u64> {
        let mut last = self
            .last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if last.is_some_and(|at| now.saturating_duration_since(at) < interval) {
            self.since.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        *last = Some(now);
        Some(self.since.swap(0, Ordering::Relaxed))
    }
}

/// Faults of the helper process that are not a message's (see
/// [`FAULT_LOG_INTERVAL`]).
static FAULTS: FaultLog = FaultLog::new();

/// Logs a fault of the helper process that is not a message's: what
/// happened, never anything of the message.
fn log_fault(what: &str, detail: &dyn std::fmt::Display, program: &std::path::Path) {
    if let Some(skipped) = FAULTS.at_error(Instant::now(), FAULT_LOG_INTERVAL) {
        tracing::error!(
            error = %detail,
            program = %program.display(),
            similar_faults_since_last_logged = skipped,
            "{what}; formatted messages are shown as text with a notice until it works \
             again (logged at most once a minute)"
        );
    } else {
        tracing::debug!(error = %detail, "{what}");
    }
}

/// Sanitises `input` in a worker started with `command`, under a memory limit
/// of `memory` bytes, by `deadline` (killed at `deadline` plus [`KILL_GRACE`]).
/// The worker has been reaped when this returns (or is killed and reaped when
/// the future is dropped, through `kill_on_drop`).
///
/// # Errors
///
/// When the worker cannot be started, or exits [`EXIT_BAD_REQUEST`] or
/// [`EXIT_FAILED`]: faults of the host, not of the message, which the caller
/// reports as busy and does not remember.
pub(crate) async fn run(
    command: &WorkerCommand,
    input: &HtmlInput,
    limits: HtmlLimits,
    memory: u64,
    deadline: Instant,
) -> io::Result<Result<SafeHtml, HtmlProblem>> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Ok(Err(HtmlProblem::TimedOut));
    }
    // The worker's CPU limit (Linux): a second kill, should the parent's
    // wall-clock kill not happen (the parent died).
    let cpu_seconds = u32::try_from(remaining.as_secs().saturating_add(2)).unwrap_or(u32::MAX);
    let Some(payload) = request_payload(limits, remaining, input) else {
        return Ok(Err(HtmlProblem::TooComplex));
    };
    let preamble = html_worker_preamble(memory, cpu_seconds);
    // On a blocking thread: starting a process takes about 45 ms on Windows.
    // If this call is dropped meanwhile, the child is dropped with the
    // finished task's output and `kill_on_drop` still kills it.
    let started = {
        let command = command.clone();
        tokio::task::spawn_blocking(move || {
            let child = spawn(&command)?;
            let containment = contain(&child);
            Ok::<_, io::Error>((child, containment))
        })
        .await
        .unwrap_or_else(|e| Err(io::Error::other(e.to_string())))
    };
    let (mut child, _containment) = started.inspect_err(|e| {
        log_fault(
            "cannot start the HTML mail helper process",
            e,
            &command.program,
        );
    })?;
    let max_payload = max_response_payload(limits);
    // Magic, length, payload, checksum, and one byte to see a longer answer.
    let max_read = to_u64(max_payload).saturating_add(17);
    let mut stdin = child.stdin.take();
    let mut stdout = child.stdout.take();
    let exchange = async {
        let write = async {
            if let Some(pipe) = stdin.take() {
                // A worker that stops reading (it died) breaks the pipe; its
                // exit status says what happened.
                let mut pipe = tokio::io::BufWriter::with_capacity(WRITE_CHUNK, pipe);
                let _ = write_request(&mut pipe, &preamble, &payload).await;
                let _ = pipe.shutdown().await;
            }
        };
        let read = async {
            let mut out = Vec::new();
            if let Some(pipe) = stdout.as_mut() {
                let _ = pipe.take(max_read).read_to_end(&mut out).await;
            }
            out
        };
        let ((), out) = tokio::join!(write, read);
        if to_u64(out.len()) >= max_read {
            // Too long an answer: do not wait for the rest.
            let _ = child.start_kill();
        }
        let status = child.wait().await;
        (out, status)
    };
    let killed_at = tokio::time::Instant::from_std(deadline + KILL_GRACE);
    let Ok((out, status)) = tokio::time::timeout_at(killed_at, exchange).await else {
        // Kill and reap.
        let _ = child.kill().await;
        tracing::warn!("the HTML mail helper process ran past its deadline and was stopped");
        return Ok(Err(HtmlProblem::TimedOut));
    };
    drop(stdout);
    let status = match status {
        Ok(status) => status,
        Err(e) => {
            let _ = child.kill().await;
            tracing::warn!(error = %e, "lost the HTML mail helper process");
            return Ok(Err(HtmlProblem::TooComplex));
        }
    };
    if !status.success() {
        let code = status.code().and_then(|c| u8::try_from(c).ok());
        if let Some(code @ (EXIT_BAD_REQUEST | EXIT_FAILED)) = code {
            let what = if code == EXIT_BAD_REQUEST {
                "the HTML mail helper process refused its request (exit 2: a protocol \
                 mismatch, such as an executable replaced while the server runs)"
            } else {
                "the HTML mail helper process could not set up its limits or its thread \
                 (exit 3: memory pressure or a resource limit of the host)"
            };
            log_fault(what, &status, &command.program);
            return Err(io::Error::other(what));
        }
        tracing::warn!(
            %status,
            "the HTML mail helper process stopped (a limit, or a crash); the message is \
             shown as text"
        );
        return Ok(Err(HtmlProblem::TooComplex));
    }
    // Checked and decoded off the runtime's threads: a checksum over and a
    // UTF-8 check of up to `max_payload` bytes.
    let decoded = tokio::task::spawn_blocking(move || decode_response(out, max_payload))
        .await
        .ok()
        .flatten();
    Ok(decoded.unwrap_or_else(|| {
        tracing::warn!(
            "the HTML mail helper process gave no valid answer; the message is shown as text"
        );
        Err(HtmlProblem::TooComplex)
    }))
}

/// Starts the worker: cleared environment, neutral working directory, only the
/// two pipes (standard error discarded), killed when dropped.
fn spawn(command: &WorkerCommand) -> io::Result<tokio::process::Child> {
    let mut cmd = tokio::process::Command::new(&command.program);
    cmd.args(&command.args)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.current_dir("/");
    #[cfg(windows)]
    {
        // Windows needs SystemRoot to start a process normally; nothing else.
        if let Some(root) = std::env::var_os("SystemRoot") {
            cmd.env("SystemRoot", root);
        }
        if let Some(dir) = command.program.parent().filter(|d| d.is_dir()) {
            cmd.current_dir(dir);
        }
        // CREATE_NO_WINDOW: no console window for the worker.
        cmd.creation_flags(0x0800_0000);
    }
    cmd.spawn()
}

/// Windows: a Job Object that kills the worker when its handle closes, which
/// also happens when the server process ends however it ends. `None` (logged
/// once) if it cannot be set up; the wall-clock kill still applies.
#[cfg(windows)]
fn contain(child: &tokio::process::Child) -> Option<win32job::Job> {
    use std::sync::atomic::AtomicBool;
    static LOGGED: AtomicBool = AtomicBool::new(false);
    let job = (|| {
        let handle = child.raw_handle()?;
        let mut info = win32job::ExtendedLimitInfo::new();
        info.limit_kill_on_job_close();
        let job = win32job::Job::create_with_limit_info(&info).ok()?;
        job.assign_process(handle as isize).ok()?;
        Some(job)
    })();
    if job.is_none() && !LOGGED.swap(true, Ordering::Relaxed) {
        tracing::warn!("cannot put the HTML mail helper process in a Job Object");
    }
    job
}

/// Elsewhere nothing: the parent's wall-clock kill (and on Linux the
/// worker's CPU limit) apply.
#[cfg(not(windows))]
fn contain(_child: &tokio::process::Child) -> NoContainment {
    NoContainment
}

/// What [`contain`] holds where there is no Job Object: nothing.
#[cfg(not(windows))]
struct NoContainment;

/// The text of the start-up self-check message.
const SELF_CHECK_HTML: &str = "<p>WeMailIt</p>";

/// A host's start-up self-check: sanitises a tiny message once with `worker`
/// under `limits`, so that a helper process that cannot start (a read-only or
/// `noexec` mount, a missing executable) or does not work is reported at
/// start-up rather than at the first message. Always passes in-process.
///
/// # Errors
///
/// What went wrong, without any message content (there is none).
pub async fn self_check(worker: &HtmlWorker, limits: &EngineLimits) -> Result<(), String> {
    let input = HtmlInput {
        html: SELF_CHECK_HTML.to_owned(),
        inline: Vec::new(),
        remote: Vec::new(),
    };
    match sanitize_html(worker, input, limits).await {
        Ok(Ok(safe)) if safe.html == SELF_CHECK_HTML => Ok(()),
        Ok(Ok(_)) => Err("the helper process gave unexpected output".to_owned()),
        Ok(Err(problem)) => Err(format!("the helper process ended the check as {problem:?}")),
        Err(e) => Err(e.to_string()),
    }
}

/// Sanitises `input` with `worker` under `limits` (deadline: now plus
/// [`EngineLimits::html_time_budget`]), outside the engine's display slots and
/// cache: for a host's start-up check and for tests comparing the two ways.
///
/// # Errors
///
/// [`crate::ErrorCode::Busy`] when a worker process cannot be started or
/// exits with a status that is not the message's doing ([`run`]).
pub async fn sanitize_html(
    worker: &HtmlWorker,
    input: HtmlInput,
    limits: &EngineLimits,
) -> crate::Result<Result<SafeHtml, HtmlProblem>> {
    let html_limits = limits.html_limits();
    let deadline = Instant::now() + limits.html_time_budget;
    match worker {
        HtmlWorker::InProcess => {
            crate::engine::blocking(move || {
                Ok(crate::html::sanitize_with(
                    &input.html,
                    input.inline,
                    input.remote,
                    html_limits,
                    deadline,
                ))
            })
            .await
        }
        HtmlWorker::Process(command) => run(
            command,
            &input,
            html_limits,
            limits.html_worker_memory,
            deadline,
        )
        .await
        .map_err(|_| unavailable()),
    }
}

/// The error of a sanitisation whose worker could not be started or failed
/// for a reason that is not the message's.
pub(crate) fn unavailable() -> crate::Error {
    crate::Error::Busy("formatted messages cannot be prepared right now".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> HtmlLimits {
        EngineLimits::default().html_limits()
    }

    fn request() -> Request {
        Request {
            limits: limits(),
            remaining: Duration::from_millis(1500),
            input: HtmlInput {
                html: "<p>Hello <b>there</b></p>".into(),
                inline: vec![
                    ("logo@example.org".into(), b"\x89PNG....".to_vec()),
                    ("empty@example.org".into(), Vec::new()),
                ],
                remote: vec![("https://pics.example/a.png".into(), b"\x89PNG....".to_vec())],
            },
        }
    }

    /// What the parent writes for `r` (through the same writer).
    fn encode(r: &Request) -> Option<Vec<u8>> {
        let payload = request_payload(r.limits, r.remaining, &r.input)?;
        let mut out = Vec::new();
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(write_request(
                &mut out,
                &html_worker_preamble(384 << 20, 4),
                &payload,
            ))
            .unwrap();
        Some(out)
    }

    fn decode(bytes: &[u8], max: usize) -> Option<Result<SafeHtml, HtmlProblem>> {
        decode_response(bytes.to_vec(), max)
    }

    /// Runs the worker on `input`, as a host would, but without limiting this
    /// test process (on Linux the real limits are process-wide).
    fn worker(input: &[u8]) -> (u8, Vec<u8>) {
        let mut out = Vec::new();
        let code = serve(input, &mut out, |_, _| Ok(()));
        (code, out)
    }

    #[test]
    fn a_request_round_trips() {
        let r = request();
        let bytes = encode(&r).unwrap();
        let mut input = &bytes[..];
        let mut pre = [0u8; PREAMBLE_LEN];
        Read::read_exact(&mut input, &mut pre).unwrap();
        assert_eq!(&pre, &html_worker_preamble(384 << 20, 4));
        assert_eq!(read_request(&mut input).unwrap(), r);
    }

    #[test]
    fn responses_round_trip() {
        let max = max_response_payload(limits());
        for result in [
            Ok(SafeHtml {
                html: "<p>x</p>".into(),
                remote_images_blocked: 3,
                images_removed: 7,
                remote_images_loaded: 2,
                remote_sources: vec![
                    crate::html::RemoteSource {
                        address: "https://pics.example/a.png".into(),
                        images: 2,
                    },
                    crate::html::RemoteSource {
                        address: "http://pics.example/b.gif".into(),
                        images: 1,
                    },
                ],
                remote_images_over_limit: 4,
            }),
            Ok(SafeHtml {
                html: String::new(),
                ..SafeHtml::default()
            }),
            Err(HtmlProblem::TooLarge),
            Err(HtmlProblem::TooComplex),
            Err(HtmlProblem::TimedOut),
            Err(HtmlProblem::Unsafe),
        ] {
            let bytes = encode_html_response(&result);
            assert_eq!(decode(&bytes, max), Some(result));
        }
    }

    #[test]
    fn the_worker_sanitises_one_request() {
        let bytes = encode(&request()).unwrap();
        let (code, out) = worker(&bytes);
        assert_eq!(code, EXIT_OK);
        let result = decode(&out, max_response_payload(limits())).unwrap();
        assert_eq!(result.unwrap().html, "<p>Hello <b>there</b></p>");
    }

    #[test]
    fn truncated_and_corrupted_responses_are_refused() {
        let max = max_response_payload(limits());
        let good = encode_html_response(&Ok(SafeHtml {
            html: "<p>a whole document</p>".into(),
            ..SafeHtml::default()
        }));
        for n in 0..good.len() {
            assert_eq!(decode(&good[..n], max), None, "cut at {n}");
        }
        for i in 0..good.len() {
            let mut bad = good.clone();
            bad[i] ^= 0x41;
            assert_eq!(decode(&bad, max), None, "byte {i} changed");
        }
        let mut longer = good.clone();
        longer.push(0);
        assert_eq!(decode(&longer, max), None, "data after the frame");
        // Two frames are not one.
        let mut twice = good.clone();
        twice.extend_from_slice(&good);
        assert_eq!(decode(&twice, max), None);
    }

    #[test]
    fn oversized_and_garbage_responses_are_refused() {
        let html = "x".repeat(100);
        let good = encode_html_response(&Ok(SafeHtml {
            html,
            ..SafeHtml::default()
        }));
        assert!(decode(&good, 200).is_some());
        assert_eq!(decode(&good, 50), None, "over the reader's limit");
        // A length that claims more than there is.
        let mut claims = good.clone();
        claims[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(decode(&claims, usize::MAX), None);
        let mut state = 0x1234_5678_u32;
        for len in [0, 1, 7, 16, 17, 100, 5000] {
            let junk: Vec<u8> = (0..len)
                .map(|_| {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    state.to_le_bytes()[0]
                })
                .collect();
            assert_eq!(decode(&junk, usize::MAX), None);
        }
        // A well-framed payload that is not a response.
        for payload in [&[2u8][..], &[0, 9], &[0, 1, 0], &[1, 0, 0], &[]] {
            let f = frame(RESPONSE_MAGIC, payload).unwrap();
            assert_eq!(decode(&f, usize::MAX), None, "{payload:?}");
        }
        // Not UTF-8.
        let mut payload = vec![1, 0, 0, 0, 0, 0, 0, 0, 0];
        put_bytes(&mut payload, &[0xff, 0xfe]).unwrap();
        let f = frame(RESPONSE_MAGIC, &payload).unwrap();
        assert_eq!(decode(&f, usize::MAX), None);
    }

    #[test]
    fn the_worker_refuses_anything_but_one_whole_request() {
        let good = encode(&request()).unwrap();
        // Empty input, a cut preamble, a cut frame.
        for n in [
            0,
            1,
            PREAMBLE_LEN - 1,
            PREAMBLE_LEN,
            PREAMBLE_LEN + 9,
            good.len() - 1,
        ] {
            let (code, out) = worker(&good[..n]);
            assert_eq!(code, EXIT_BAD_REQUEST, "cut at {n}");
            assert_eq!(out, Vec::<u8>::new());
        }
        // Data after the request.
        let mut more = good.clone();
        more.push(b'x');
        assert_eq!(worker(&more), (EXIT_BAD_REQUEST, Vec::new()));
        // A wrong magic or version, no memory limit, a corrupted payload.
        for (at, value) in [(0, b'X'), (4, 9), (8, 0), (PREAMBLE_LEN + 20, 0xee)] {
            let mut bad = good.clone();
            if at == 8 {
                bad[8..16].fill(0);
            } else {
                bad[at] ^= value;
            }
            assert_eq!(worker(&bad), (EXIT_BAD_REQUEST, Vec::new()), "byte {at}");
        }
        // A frame claiming more than the largest request.
        let mut huge = good[..PREAMBLE_LEN].to_vec();
        huge.extend_from_slice(&REQUEST_MAGIC);
        huge.extend_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(worker(&huge), (EXIT_BAD_REQUEST, Vec::new()));
        // A limit that cannot be applied stops the worker before it reads on.
        let mut out = Vec::new();
        let code = serve(&good[..], &mut out, |memory, cpu| {
            assert_eq!((memory, cpu), (384 << 20, 4));
            Err(io::Error::other("refused"))
        });
        assert_eq!(code, EXIT_FAILED);
        assert_eq!(out, Vec::<u8>::new());
    }

    /// The request written piece by piece is exactly one frame of the whole
    /// payload, as the worker reads it.
    #[test]
    fn the_request_is_written_as_one_frame_from_its_pieces() {
        let r = request();
        let payload = request_payload(r.limits, r.remaining, &r.input).unwrap();
        let whole: Vec<u8> = payload.pieces.concat();
        assert_eq!(usize::try_from(payload.len).unwrap(), whole.len());
        let mut expected = html_worker_preamble(384 << 20, 4).to_vec();
        expected.extend(frame(REQUEST_MAGIC, &whole).unwrap());
        assert_eq!(encode(&r).unwrap(), expected);
        // The message's bytes are borrowed, not copied.
        assert!(matches!(payload.pieces[1], Cow::Borrowed(_)));
        // Larger than one write step.
        let mut big = request();
        big.input.html = "<p>x</p>".repeat(3 * WRITE_CHUNK / 8 + 5);
        let bytes = encode(&big).unwrap();
        let mut input = &bytes[PREAMBLE_LEN..];
        assert_eq!(read_request(&mut input).unwrap(), big);
    }

    /// Linux: a host that is its own worker starts its running image
    /// (`/proc/self/exe`), not the path it was started from; elsewhere that
    /// path.
    #[test]
    fn the_running_executable_is_the_worker() {
        let command = WorkerCommand::current_exe("html-worker").unwrap();
        assert_eq!(command.args, vec![OsString::from("html-worker")]);
        #[cfg(target_os = "linux")]
        assert_eq!(command.program, PathBuf::from(LINUX_RUNNING_IMAGE));
        #[cfg(not(target_os = "linux"))]
        assert_eq!(command.program, std::env::current_exe().unwrap());
    }

    /// A fault that is not a message's is logged at error level once, then at
    /// most once per interval, with the count of those in between.
    #[test]
    fn faults_are_logged_at_error_at_most_once_per_interval() {
        let log = FaultLog::new();
        let t0 = Instant::now();
        let minute = Duration::from_mins(1);
        assert_eq!(log.at_error(t0, minute), Some(0));
        assert_eq!(log.at_error(t0 + Duration::from_secs(1), minute), None);
        assert_eq!(log.at_error(t0 + Duration::from_secs(59), minute), None);
        assert_eq!(log.at_error(t0 + minute, minute), Some(2));
        assert_eq!(log.at_error(t0 + minute, minute), None);
        assert_eq!(log.at_error(t0 + 3 * minute, minute), Some(1));
    }

    #[test]
    fn requests_over_the_largest_payload_are_not_sent() {
        let mut r = request();
        r.input.inline = vec![("big@example.org".into(), vec![0; MAX_REQUEST_PAYLOAD])];
        assert_eq!(encode(&r), None);
    }

    #[test]
    fn the_response_limit_leaves_room_for_any_sanitised_output() {
        let l = limits();
        // Default limits: about 56 MiB.
        let max = max_response_payload(l);
        assert!(max >= 16 * l.max_html_bytes + 2 * l.max_images_total);
        assert!(max < 64 * 1024 * 1024);
    }
}
