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
//!    on Linux `RLIMIT_DATA` (the memory limit; since Linux 4.7 it counts
//!    every private writable mapping, so `brk` and `mmap` heap growth and
//!    thread stacks alike), `RLIMIT_AS` (the memory limit plus
//!    [`ADDRESS_SPACE_HEADROOM`], a backstop for older kernels), `RLIMIT_CPU`,
//!    `RLIMIT_NOFILE` (16), `RLIMIT_FSIZE` (0) and `RLIMIT_CORE` (0); on
//!    every other platform the host's allocator limit (the server installs a
//!    capped global allocator there), so an allocation past the limit aborts the
//!    worker;
//! 2. reads one length-prefixed request frame (the HTML, the inline parts, the
//!    limits, the time left), checked by length and a trailing checksum, and
//!    refuses anything after it;
//! 3. runs the same [`crate::html::sanitize`] as in-process (image judging
//!    included, as it parses hostile bytes too) on a thread with an 8 MiB
//!    stack, with all of its own checks;
//! 4. writes one response frame and exits with status 0.
//!
//! The parent ([`run`]) starts the worker with a cleared environment (on
//! Windows only `SystemRoot`), a neutral working directory, standard input and
//! output piped and standard error discarded, `kill_on_drop`, and on Windows
//! inside a Job Object that kills it when the parent's handle closes (so a
//! crashed server leaves no worker behind). It kills and reaps the worker at the
//! deadline plus [`KILL_GRACE`], reads at most [`max_response_payload`] bytes,
//! and accepts a result only from a complete frame (magic, length, payload,
//! checksum, nothing after it) **and** exit status 0: a worker killed in the
//! middle of writing never yields a partial document.
//!
//! # Outcomes
//!
//! | What happened | Outcome |
//! |---|---|
//! | A complete frame and exit status 0 | the worker's own outcome |
//! | Killed at the deadline plus grace | [`HtmlProblem::TimedOut`] |
//! | Killed by a limit, crashed, non-zero exit, truncated, malformed or oversized response | [`HtmlProblem::TooComplex`] |
//! | The worker could not be started | an error ([`crate::ErrorCode::Busy`]), not remembered |
//!
//! The worker's output is trusted as sanitised HTML: it is the result of the
//! same code on the same input. Running that code in another process changes
//! nothing about whether its output is safe; it only bounds what a failure
//! costs. A worker that has been taken over (memory corruption in the parser)
//! could write anything, exactly as the same sanitiser in-process could; the
//! sandboxed frame and its content policy remain the second line of defence for
//! that case. What the parent does not trust is that the worker *finished*:
//! only a complete, checked frame from a worker that exited normally counts.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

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

    /// The running executable ([`std::env::current_exe`]) with `subcommand`:
    /// a host that is its own worker.
    ///
    /// # Errors
    ///
    /// When the path of the running executable cannot be found.
    pub fn current_exe(subcommand: &str) -> io::Result<Self> {
        Ok(Self::new(std::env::current_exe()?, [subcommand]))
    }
}

/// What the sanitiser works on: the decoded HTML part and the message's inline
/// parts (Content-ID without angle brackets, decoded bytes) in message order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HtmlInput {
    /// The HTML part, decoded.
    pub html: String,
    /// Inline parts that `cid:` URLs may refer to.
    pub inline: Vec<(String, Vec<u8>)>,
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
const PROTOCOL_VERSION: u32 = 1;
/// Magic, version, memory limit (u64), CPU seconds (u32).
const PREAMBLE_LEN: usize = 4 + 4 + 8 + 4;

/// Worker exit status: the response was written.
pub const EXIT_OK: u8 = 0;
/// Worker exit status: no valid request (wrong arguments, a terminal, empty or
/// malformed input, data after the request).
pub const EXIT_BAD_REQUEST: u8 = 2;
/// Worker exit status: the limits could not be applied, or the sanitiser
/// thread could not run, or the response could not be written.
pub const EXIT_FAILED: u8 = 3;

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

/// FNV-1a over `bytes`: the frames' integrity check (against truncation and
/// corruption, not against a worker that lies; see the module documentation).
fn checksum(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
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

fn request_payload(l: HtmlLimits, remaining: Duration, input: &HtmlInput) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(
        input.html.len()
            + input
                .inline
                .iter()
                .map(|(i, d)| i.len() + d.len() + 8)
                .sum::<usize>()
            + 128,
    );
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
        put_u64(&mut out, to_u64(v));
    }
    put_u64(
        &mut out,
        u64::try_from(remaining.as_micros()).unwrap_or(u64::MAX),
    );
    put_bytes(&mut out, input.html.as_bytes())?;
    put_u32(&mut out, u32::try_from(input.inline.len()).ok()?);
    for (id, data) in &input.inline {
        put_bytes(&mut out, id.as_bytes())?;
        put_bytes(&mut out, data)?;
    }
    (out.len() <= MAX_REQUEST_PAYLOAD).then_some(out)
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
    let count = usize::try_from(c.u32()?).ok()?;
    let mut inline = Vec::new();
    for _ in 0..count {
        let id = c.string()?;
        let data = c.bytes()?.to_vec();
        inline.push((id, data));
    }
    c.finished().then_some(Request {
        limits,
        remaining,
        input: HtmlInput { html, inline },
    })
}

/// The preamble: read before the limits are applied, so fixed-size.
fn preamble(memory: u64, cpu_seconds: u32) -> [u8; PREAMBLE_LEN] {
    let mut out = [0u8; PREAMBLE_LEN];
    out[..4].copy_from_slice(&REQUEST_MAGIC);
    out[4..8].copy_from_slice(&PROTOCOL_VERSION.to_le_bytes());
    out[8..16].copy_from_slice(&memory.to_le_bytes());
    out[16..20].copy_from_slice(&cpu_seconds.to_le_bytes());
    out
}

/// What the parent writes: the preamble and the request frame. `None` when the
/// request is larger than [`MAX_REQUEST_PAYLOAD`].
fn encode_request(
    limits: HtmlLimits,
    remaining: Duration,
    input: &HtmlInput,
    memory: u64,
    cpu_seconds: u32,
) -> Option<Vec<u8>> {
    let payload = request_payload(limits, remaining, input)?;
    let mut out = preamble(memory, cpu_seconds).to_vec();
    out.extend(frame(REQUEST_MAGIC, &payload)?);
    Some(out)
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
/// bytes of payload.
pub(crate) fn decode_response(
    bytes: &[u8],
    max_payload: usize,
) -> Option<Result<SafeHtml, HtmlProblem>> {
    let mut c = Cursor { rest: bytes };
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
    let result = match p.u8()? {
        0 => Err(problem_of(p.u8()?)?),
        1 => {
            let remote_images_blocked = p.u32()?;
            let images_removed = p.u32()?;
            let html = p.string()?;
            Ok(SafeHtml {
                html,
                remote_images_blocked,
                images_removed,
            })
        }
        _ => return None,
    };
    p.finished().then_some(result)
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
/// ([`EXIT_OK`], [`EXIT_BAD_REQUEST`], [`EXIT_FAILED`]).
///
/// A host's worker entry point calls this and nothing else: no configuration,
/// no logging, no database, no network. `heap_limit` sets the host's
/// allocator limit where it has one (see the module documentation).
pub fn html_worker_main(
    stdin: impl Read,
    stdout: impl Write,
    heap_limit: Option<&dyn Fn(u64) -> bool>,
) -> u8 {
    serve(stdin, stdout, |memory, cpu| {
        apply_limits(memory, cpu, heap_limit)
    })
}

/// [`html_worker_main`] with the limits applied by `limit`.
fn serve(
    mut stdin: impl Read,
    mut stdout: impl Write,
    limit: impl FnOnce(u64, u64) -> io::Result<()>,
) -> u8 {
    if let Err(code) = prepare_with(&mut stdin, limit) {
        return code;
    }
    let Some(request) = read_request(&mut stdin) else {
        return EXIT_BAD_REQUEST;
    };
    let deadline = Instant::now() + request.remaining;
    let Request { limits, input, .. } = request;
    let Ok(thread) = std::thread::Builder::new()
        .name("html-worker".into())
        .stack_size(WORKER_STACK)
        .spawn(move || crate::html::sanitize(&input.html, input.inline, limits, deadline))
    else {
        return EXIT_FAILED;
    };
    let Ok(result) = thread.join() else {
        return EXIT_FAILED;
    };
    let response = encode_html_response(&result);
    if stdout
        .write_all(&response)
        .and_then(|()| stdout.flush())
        .is_err()
    {
        return EXIT_FAILED;
    }
    EXIT_OK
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

/// Logged once: a worker could not be started.
static SPAWN_FAILURE_LOGGED: AtomicBool = AtomicBool::new(false);

/// Sanitises `input` in a worker started with `command`, under a memory limit
/// of `memory` bytes, by `deadline` (killed at `deadline` plus [`KILL_GRACE`]).
/// The worker has been reaped when this returns (or is killed and reaped when
/// the future is dropped, through `kill_on_drop`).
///
/// # Errors
///
/// When the worker cannot be started.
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
    let Some(bytes) = encode_request(limits, remaining, input, memory, cpu_seconds) else {
        return Ok(Err(HtmlProblem::TooComplex));
    };
    let mut child = spawn(command).inspect_err(|e| {
        if SPAWN_FAILURE_LOGGED.swap(true, Ordering::Relaxed) {
            tracing::debug!(error = %e, "cannot start the HTML mail helper process");
        } else {
            tracing::error!(
                error = %e,
                program = %command.program.display(),
                "cannot start the HTML mail helper process; HTML mail is shown as text"
            );
        }
    })?;
    #[cfg(windows)]
    let _job = contain(&child);
    let max_payload = max_response_payload(limits);
    // Magic, length, payload, checksum, and one byte to see a longer answer.
    let max_read = to_u64(max_payload).saturating_add(17);
    let mut stdin = child.stdin.take();
    let mut stdout = child.stdout.take();
    let exchange = async {
        let write = async {
            if let Some(mut pipe) = stdin.take() {
                // A worker that stops reading (it died) breaks the pipe; its
                // exit status says what happened.
                let _ = pipe.write_all(&bytes).await;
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
        tracing::warn!(
            %status,
            "the HTML mail helper process stopped (a limit, or a crash); the message is \
             shown as text"
        );
        return Ok(Err(HtmlProblem::TooComplex));
    }
    Ok(decode_response(&out, max_payload).unwrap_or_else(|| {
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

/// Sanitises `input` with `worker` under `limits` (deadline: now plus
/// [`EngineLimits::html_time_budget`]), outside the engine's display slots and
/// cache: for a host's start-up check and for tests comparing the two ways.
///
/// # Errors
///
/// [`crate::ErrorCode::Busy`] when a worker process cannot be started.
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
                Ok(crate::html::sanitize(
                    &input.html,
                    input.inline,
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

/// The error of a sanitisation whose worker could not be started.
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
            },
        }
    }

    fn encode(r: &Request) -> Option<Vec<u8>> {
        encode_request(r.limits, r.remaining, &r.input, 384 << 20, 4)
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
        assert_eq!(&pre, &preamble(384 << 20, 4));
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
            }),
            Ok(SafeHtml {
                html: String::new(),
                remote_images_blocked: 0,
                images_removed: 0,
            }),
            Err(HtmlProblem::TooLarge),
            Err(HtmlProblem::TooComplex),
            Err(HtmlProblem::TimedOut),
            Err(HtmlProblem::Unsafe),
        ] {
            let bytes = encode_html_response(&result);
            assert_eq!(decode_response(&bytes, max), Some(result));
        }
    }

    #[test]
    fn the_worker_sanitises_one_request() {
        let bytes = encode(&request()).unwrap();
        let (code, out) = worker(&bytes);
        assert_eq!(code, EXIT_OK);
        let result = decode_response(&out, max_response_payload(limits())).unwrap();
        assert_eq!(result.unwrap().html, "<p>Hello <b>there</b></p>");
    }

    #[test]
    fn truncated_and_corrupted_responses_are_refused() {
        let max = max_response_payload(limits());
        let good = encode_html_response(&Ok(SafeHtml {
            html: "<p>a whole document</p>".into(),
            remote_images_blocked: 0,
            images_removed: 0,
        }));
        for n in 0..good.len() {
            assert_eq!(decode_response(&good[..n], max), None, "cut at {n}");
        }
        for i in 0..good.len() {
            let mut bad = good.clone();
            bad[i] ^= 0x41;
            assert_eq!(decode_response(&bad, max), None, "byte {i} changed");
        }
        let mut longer = good.clone();
        longer.push(0);
        assert_eq!(decode_response(&longer, max), None, "data after the frame");
        // Two frames are not one.
        let mut twice = good.clone();
        twice.extend_from_slice(&good);
        assert_eq!(decode_response(&twice, max), None);
    }

    #[test]
    fn oversized_and_garbage_responses_are_refused() {
        let html = "x".repeat(100);
        let good = encode_html_response(&Ok(SafeHtml {
            html,
            remote_images_blocked: 0,
            images_removed: 0,
        }));
        assert!(decode_response(&good, 200).is_some());
        assert_eq!(decode_response(&good, 50), None, "over the reader's limit");
        // A length that claims more than there is.
        let mut claims = good.clone();
        claims[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(decode_response(&claims, usize::MAX), None);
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
            assert_eq!(decode_response(&junk, usize::MAX), None);
        }
        // A well-framed payload that is not a response.
        for payload in [&[2u8][..], &[0, 9], &[0, 1, 0], &[1, 0, 0], &[]] {
            let f = frame(RESPONSE_MAGIC, payload).unwrap();
            assert_eq!(decode_response(&f, usize::MAX), None, "{payload:?}");
        }
        // Not UTF-8.
        let mut payload = vec![1, 0, 0, 0, 0, 0, 0, 0, 0];
        put_bytes(&mut payload, &[0xff, 0xfe]).unwrap();
        let f = frame(RESPONSE_MAGIC, &payload).unwrap();
        assert_eq!(decode_response(&f, usize::MAX), None);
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
