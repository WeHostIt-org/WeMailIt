//! The HTML mail worker (`wemailit_core::html_worker`): the server binary's
//! own `html-worker` sanitises the shared corpus exactly as the sanitiser does
//! in-process; the subcommand is hidden and refuses anything but one request;
//! and a misbehaving worker (`test-support/html_worker_helper.rs`, a test-only
//! binary) is stopped, mapped to the right outcome and reaped, and its display
//! slots are given back.

mod common;

use std::fmt::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use serde_json::Value;
use wemailit_core::html_worker::{sanitize_html, KILL_GRACE};
use wemailit_core::{EngineLimits, HtmlInput, HtmlProblem, HtmlWorker, SafeHtml, WorkerCommand};

use common::mailfake::{self, ADA, ADA_PASSWORD};
use common::TempDir;

const SERVER: &str = env!("CARGO_BIN_EXE_wemailit-server");
const HELPER: &str = env!("CARGO_BIN_EXE_wemailit-test-html-worker");

/// A 1×1 PNG (as in the engine's corpus test).
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89\0\0\0\rIDATx\xdac\xf8\x0f\x00\x00\x01\x01\x00\x05\x18\xd8N\0\0\0\0IEND\xaeB`\x82";

/// Tests that keep the machine busy for seconds (the corpus, the real-sized
/// messages) take this for writing; tests whose outcome rests on short
/// deadlines or CPU time take it for reading, so the two never run at once.
static MACHINE: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

fn real() -> HtmlWorker {
    HtmlWorker::Process(WorkerCommand::new(SERVER, ["html-worker"]))
}

fn helper(args: &[&str]) -> HtmlWorker {
    HtmlWorker::Process(WorkerCommand::new(HELPER, args.iter().copied()))
}

fn input(html: &str) -> HtmlInput {
    HtmlInput {
        html: html.to_owned(),
        inline: Vec::new(),
        remote: Vec::new(),
    }
}

/// Small limits: a small response limit, and a short deadline.
fn small_limits() -> EngineLimits {
    let mut l = EngineLimits::default();
    l.max_html_size = 64 * 1024;
    l.max_html_image_size = 64 * 1024;
    l.max_html_images_total = 64 * 1024;
    l.max_html_elements = 1000;
    l.html_time_budget = Duration::from_millis(500);
    l.html_worker_memory = 64 * 1024 * 1024;
    l
}

/// The HTML of a corpus case (as `html_tests.rs` builds it).
fn case_html(case: &Value) -> String {
    if let Some(html) = case["html"].as_str() {
        return html.to_owned();
    }
    if let Some(depth) = case["deep"].as_u64() {
        let depth = usize::try_from(depth).unwrap();
        return format!("{}x{}", "<div>".repeat(depth), "</div>".repeat(depth));
    }
    let times = usize::try_from(case["times"].as_u64().unwrap()).unwrap();
    let prefix = case["prefix"].as_str().unwrap_or_default();
    format!("{prefix}{}", case["repeat"].as_str().unwrap().repeat(times))
}

/// CRC-32 (PNG chunks).
fn crc32(bytes: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in bytes {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 == 1 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
    }
    !c
}

/// A valid 8-bit RGB PNG of `width` × `height` whose image data is stored
/// (uncompressed deflate blocks), so it is about `3 × width × height` bytes
/// and decodes in any viewer.
fn png(width: u32, height: u32, seed: u8) -> Vec<u8> {
    let chunk = |out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]| {
        out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    };
    let mut raw = Vec::new();
    for y in 0..height {
        raw.push(0); // filter: none
        for x in 0..width {
            let v = u8::try_from((x + y) % 256).unwrap();
            raw.extend_from_slice(&[v, v.wrapping_add(seed), seed]);
        }
    }
    // zlib: header, stored blocks, Adler-32.
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, block) in blocks.iter().enumerate() {
        z.push(u8::from(i + 1 == blocks.len()));
        let len = u16::try_from(block.len()).unwrap();
        z.extend_from_slice(&len.to_le_bytes());
        z.extend_from_slice(&(!len).to_le_bytes());
        z.extend_from_slice(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &raw {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut ihdr = width.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// A real-sized newsletter: about 2 MB of ordinary HTML (tables, headings,
/// styled paragraphs, links) showing five inline PNGs of about 1 MB each
/// (4.8 MiB together), just inside the default HTML and image limits.
fn newsletter() -> HtmlInput {
    const IMAGES: usize = 5;
    let words = [
        "the",
        "council",
        "agreed",
        "on",
        "a",
        "new",
        "plan",
        "for",
        "the",
        "harbour",
        "after",
        "months",
        "of",
        "debate",
        "and",
        "residents",
        "will",
        "see",
        "work",
        "begin",
        "next",
        "spring",
        "with",
        "funding",
        "from",
        "several",
        "sources",
    ];
    let mut html = String::from(
        "<html><head><title>Weekly news</title></head><body style=\"margin:0;\
         background:#f4f4f4\"><center><table width=\"600\" cellpadding=\"0\" \
         cellspacing=\"0\" border=\"0\" style=\"background:#ffffff\">",
    );
    let mut n = 0usize;
    while html.len() + 4000 < 2_000_000 {
        let image = if n < IMAGES {
            format!(
                "<img src=\"cid:image{n}@news.example\" width=\"600\" height=\"560\" \
                 alt=\"Picture {n}\" border=\"0\">"
            )
        } else {
            String::new()
        };
        let text: Vec<&str> = (0..200).map(|i| words[(i * 7 + n) % words.len()]).collect();
        let _ = write!(
            html,
            "<tr><td style=\"padding:16px 24px;font-family:Arial,Helvetica,sans-serif;\
             color:#333333\">{image}<h2 style=\"font-size:20px;color:#111111;margin:0 0 \
             8px 0\">Story number {n}</h2><p style=\"font-size:14px;line-height:20px;\
             margin:0 0 12px 0\">{}.</p><p><a href=\"https://news.example/stories/{n}?\
             utm_source=newsletter\" style=\"color:#0066cc\">Read the whole story</a> \
             &middot; <a href=\"https://news.example/share/{n}\">Share</a></p></td></tr>",
            text.join(" ")
        );
        n += 1;
    }
    html.push_str(
        "</table><p style=\"font-size:11px;color:#999999\">You receive this because you \
         subscribed. <a href=\"https://news.example/unsubscribe\">Unsubscribe</a></p>\
         </center></body></html>",
    );
    let inline = (0..IMAGES)
        .map(|i| {
            (
                format!("image{i}@news.example"),
                png(600, 560, u8::try_from(i).unwrap()),
            )
        })
        .collect();
    HtmlInput {
        html,
        inline,
        remote: Vec::new(),
    }
}

/// The shapes that cost the sanitiser most memory and are still shown, from
/// the measurements in docs/development.md ("Worst case per sanitisation"):
/// the newsletter, a table followed by line feeds up to the HTML limit (one
/// pending table text entry per token), and a document at the node bound.
fn heavy_shown_messages() -> Vec<(&'static str, HtmlInput)> {
    let line_feeds = HtmlInput {
        html: format!("<table>{}", "\n".repeat(2 * 1024 * 1024 - 7)),
        inline: Vec::new(),
        remote: Vec::new(),
    };
    let nodes = HtmlInput {
        html: "<i>a</i>".repeat(49_000),
        inline: Vec::new(),
        remote: Vec::new(),
    };
    vec![
        ("newsletter", newsletter()),
        ("line feeds after a table", line_feeds),
        ("98 000 nodes", nodes),
    ]
}

/// The start-up self-check (`wemailit-server` runs it once) passes with the
/// real worker at the default limits (the display budget plus four times the
/// worker's measured start-up, so a busy machine cannot fail it).
#[tokio::test]
async fn the_start_up_self_check_passes() {
    let mut limits = EngineLimits::default();
    limits.html_time_budget += mailfake::worker_start_up() * 4;
    wemailit_core::html_worker::self_check(&real(), &limits)
        .await
        .unwrap_or_else(|e| {
            panic!(
                "the HTML worker's start-up self-check failed: {e}. The server would log an \
                 error at start and show every HTML message as text."
            )
        });
}

/// Real-sized messages show at the smallest memory limit the default HTML
/// limits allow (`EngineLimits::min_html_worker_memory`, 250 MiB, below the
/// 256 MiB default, so they show at the default too): the newsletter (2 MB
/// of HTML, 4.8 MiB of inline PNGs) and the heaviest shapes per byte. On
/// Linux this proves that `RLIMIT_DATA` at that limit, and the address-space
/// headroom on top, leave room for the C library's arenas; elsewhere it
/// checks the capped allocator the same way.
#[tokio::test]
async fn real_sized_messages_show_at_the_minimum_memory() {
    let _heavy = MACHINE.write().await;
    let mut limits = EngineLimits::default();
    limits.html_worker_memory = limits.min_html_worker_memory();
    assert!(limits.html_worker_memory <= EngineLimits::default().html_worker_memory);
    // Memory, not time, is what this checks (debug builds are slow).
    limits.html_time_budget = Duration::from_secs(120);
    for (name, message) in heavy_shown_messages() {
        let images = message.inline.len();
        let here = sanitize_html(&HtmlWorker::InProcess, message.clone(), &limits)
            .await
            .unwrap();
        let there = sanitize_html(&real(), message, &limits).await.unwrap();
        let shown = there.unwrap_or_else(|problem| {
            panic!(
                "{name}: the real worker refused it as {problem:?} at {} MiB (in-process: \
                 {}). On Linux this means RLIMIT_DATA ({} MiB) or RLIMIT_AS (that plus 1 GiB) \
                 is too tight for an ordinary message: raise \
                 EngineLimits::MIN_HTML_WORKER_MEMORY or the factors in \
                 min_html_worker_memory, or ADDRESS_SPACE_HEADROOM.",
                limits.html_worker_memory >> 20,
                if here.is_ok() { "shown" } else { "refused too" },
                limits.html_worker_memory >> 20,
            )
        });
        assert_eq!(Ok(&shown), here.as_ref(), "{name}: as in-process");
        assert_eq!(
            shown.html.matches("data:image/png;base64,").count(),
            images,
            "{name}: every inline image is shown"
        );
    }
}

#[tokio::test]
async fn the_corpus_comes_out_of_the_worker_as_in_process() {
    let _heavy = MACHINE.write().await;
    let corpus: Value =
        serde_json::from_str(include_str!("../../../api/html-mail-vectors.json")).unwrap();
    let cases = corpus["cases"].as_array().unwrap();
    assert!(cases.len() > 100);
    // A long deadline: the outcomes must not depend on how busy the machine is.
    let mut limits = EngineLimits::default();
    limits.html_time_budget = Duration::from_secs(60);
    let inline = vec![
        ("logo@example.org".to_owned(), PNG.to_vec()),
        (
            "vector@example.org".to_owned(),
            b"<svg xmlns=\"http://www.w3.org/2000/svg\" onload=\"alert(1)\"/>".to_vec(),
        ),
    ];
    // A remote picture as Load Images hands it over: used where a case
    // names its address, the same in the worker as here.
    let remote = vec![("https://pics.example/a.png".to_owned(), PNG.to_vec())];
    let mut shown = 0;
    let mut images = 0;
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let html = HtmlInput {
            html: case_html(case),
            inline: inline.clone(),
            remote: remote.clone(),
        };
        let here = sanitize_html(&HtmlWorker::InProcess, html.clone(), &limits)
            .await
            .unwrap();
        let there = sanitize_html(&real(), html, &limits).await.unwrap();
        assert_eq!(there, here, "{name}");
        if let Ok(safe) = &here {
            shown += 1;
            images += usize::from(safe.html.contains("data:image/png;base64,"));
        }
    }
    assert!(shown > 100, "{shown} shown");
    assert!(images > 0, "inline parts reach the worker");
}

#[test]
fn the_worker_is_hidden_and_refuses_anything_but_one_request() {
    let help = Command::new(SERVER).arg("--help").output().unwrap();
    assert!(help.status.success());
    let text = String::from_utf8(help.stdout).unwrap();
    assert!(text.contains("reset-two-step"), "{text}");
    assert!(!text.contains("html-worker"), "{text}");

    let run = |args: &[&str], stdin: &[u8]| {
        let mut child = Command::new(SERVER)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut pipe = child.stdin.take().unwrap();
        let _ = std::io::Write::write_all(&mut pipe, stdin);
        drop(pipe);
        child.wait_with_output().unwrap()
    };
    // Extra arguments, empty input, input that is not a request.
    for (args, stdin) in [
        (&["html-worker", "--help"][..], &b""[..]),
        (&["html-worker", "extra"][..], &b"WMHq"[..]),
        (&["html-worker"][..], &b""[..]),
        (&["html-worker"][..], &b"<p>just some html</p>"[..]),
        (&["html-worker"][..], &[0u8; 64][..]),
    ] {
        let out = run(args, stdin);
        assert_eq!(out.status.code(), Some(2), "{args:?} {stdin:?}");
        assert!(out.stdout.is_empty(), "{args:?}: nothing written");
    }
}

/// The slowest of a few starts of the helper, answering at once ("valid"),
/// measured with a deadline far away. On a busy machine (the whole workspace's
/// tests at once) one start can take more than a second.
async fn helper_start_up() -> Duration {
    let mut limits = small_limits();
    limits.html_time_budget = Duration::from_secs(60);
    let mut slowest = Duration::ZERO;
    for _ in 0..3 {
        let started = Instant::now();
        sanitize_html(&helper(&["valid"]), input("<p>x</p>"), &limits)
            .await
            .unwrap()
            .unwrap();
        slowest = slowest.max(started.elapsed());
    }
    slowest
}

/// Limits for a case that must end before its deadline (an answer, a
/// failure, an exit): [`small_limits`], with the deadline moved out to cover
/// four times the measured start-up of the helper on top of the usual budget,
/// so that a slow start cannot turn such a case into a time-out. Cases that
/// must time out keep [`small_limits`].
fn finishing_limits(start_up: Duration) -> EngineLimits {
    let mut limits = small_limits();
    limits.html_time_budget += start_up * 4;
    limits
}

/// What a worker that misbehaves this way comes to.
#[tokio::test]
async fn a_misbehaving_worker_is_mapped_to_an_outcome() {
    let _timed = MACHINE.read().await;
    let start_up = helper_start_up().await;
    let finishing = finishing_limits(start_up);
    let timing_out = small_limits();
    let ok = Ok(SafeHtml {
        html: "<p>from the helper</p>".into(),
        ..SafeHtml::default()
    });
    // The helper's valid answer is accepted: the path works.
    let r = sanitize_html(&helper(&["valid"]), input("<p>x</p>"), &finishing)
        .await
        .unwrap();
    assert_eq!(r, ok);
    for (mode, expected) in [
        ("valid-then-fail", HtmlProblem::TooComplex),
        ("exit-early", HtmlProblem::TooComplex),
        ("garbage", HtmlProblem::TooComplex),
        ("truncated", HtmlProblem::TooComplex),
        ("oversized", HtmlProblem::TooComplex),
        ("write-then-hang", HtmlProblem::TimedOut),
        ("sleep", HtmlProblem::TimedOut),
        ("spin", HtmlProblem::TimedOut),
    ] {
        let limits = if expected == HtmlProblem::TimedOut {
            &timing_out
        } else {
            &finishing
        };
        let started = Instant::now();
        let r = sanitize_html(&helper(&[mode]), input("<p>x</p>"), limits)
            .await
            .unwrap();
        let took = started.elapsed();
        assert_eq!(r, Err(expected), "{mode} (start-up {start_up:?})");
        assert!(
            took < limits.html_time_budget + KILL_GRACE + Duration::from_secs(3),
            "{mode} took {took:?}"
        );
        if expected == HtmlProblem::TimedOut {
            assert!(took >= limits.html_time_budget, "{mode} took {took:?}");
        }
    }
    // A worker that cannot be started is not an outcome: the display is
    // refused as busy (and not remembered).
    let missing = HtmlWorker::Process(WorkerCommand::new(
        Path::new(HELPER).with_file_name("no-such-worker-here"),
        ["html-worker"],
    ));
    let err = sanitize_html(&missing, input("<p>x</p>"), &finishing)
        .await
        .unwrap_err();
    assert!(matches!(err, wemailit_core::Error::Busy(_)), "{err}");
    // Nor is a worker that exits 2 (a protocol mismatch) or 3 (its limits or
    // its thread could not be set up): faults of the host, not the message.
    for mode in ["exit-bad-request", "exit-failed"] {
        let err = sanitize_html(&helper(&[mode]), input("<p>x</p>"), &finishing)
            .await
            .unwrap_err();
        assert!(
            matches!(err, wemailit_core::Error::Busy(_)),
            "{mode}: {err}"
        );
    }
}

/// Through the server: a worker fault that is not the message's (exit 3) is
/// reported as busy and not remembered, so the next display tries again (a
/// new worker starts), where a `too_complex` would have been remembered.
#[tokio::test]
async fn a_worker_fault_is_busy_and_not_remembered() {
    let _timed = MACHINE.read().await;
    let dir = TempDir::new();
    let pid_file = dir.path().join("worker.pid");
    let pid_arg = pid_file.to_str().unwrap().to_owned();
    let (fake, s) = mailfake::start_with_mail(move |mut o| {
        o.html_worker = helper(&["exit-failed", &pid_arg]);
        o
    })
    .await;
    let raw = format!(
        "Message-ID: <fault@example.net>\r\nFrom: a@example.net\r\nTo: {ADA}\r\n\
         Subject: Host Fault\r\nMIME-Version: 1.0\r\nContent-Type: text/html; \
         charset=utf-8\r\n\r\n<p>Hello</p>\r\n"
    );
    fake.add_raw_message("INBOX", raw.as_bytes());
    let mut ada = mailbox_user(&s).await;
    let listed = inbox(&mut ada).await;
    let id = &listed.iter().find(|(s, _)| s == "Host Fault").unwrap().1;
    for attempt in 0..2 {
        let _ = std::fs::remove_file(&pid_file);
        let r = ada.get(&format!("/api/v1/mail/messages/{id}/body")).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert_eq!(
            r.json()["html"]["status"],
            "busy",
            "attempt {attempt}: {}",
            r.body
        );
        assert!(
            pid_file.exists(),
            "attempt {attempt}: a worker was started (the fault was not remembered)"
        );
    }
}

/// Through the server: a display that times out costs several starts of the
/// person's display budget (it held a slot for the whole budget), so someone
/// opening only messages that time out cannot keep display slots taken.
#[tokio::test]
async fn a_timed_out_display_costs_several_starts() {
    let _timed = MACHINE.read().await;
    let (fake, s) = mailfake::start_with_mail(move |mut o| {
        o.html_worker = helper(&["sleep"]);
        o.limits.html_time_budget = Duration::from_millis(300);
        // Ten starts, none back during the test.
        o.limits.html_render_burst = 10;
        o.limits.html_render_interval = Duration::from_hours(1);
        o
    })
    .await;
    for (i, subject) in ["Slow One", "Slow Two"].iter().enumerate() {
        let raw = format!(
            "Message-ID: <slow-{i}@example.net>\r\nFrom: a@example.net\r\nTo: {ADA}\r\n\
             Subject: {subject}\r\nMIME-Version: 1.0\r\nContent-Type: text/html; \
             charset=utf-8\r\n\r\n<p>Hello</p>\r\n"
        );
        fake.add_raw_message("INBOX", raw.as_bytes());
    }
    let mut ada = mailbox_user(&s).await;
    let listed = inbox(&mut ada).await;
    let id_of = |subject: &str| listed.iter().find(|(s, _)| s == subject).unwrap().1.clone();
    let r = ada
        .get(&format!("/api/v1/mail/messages/{}/body", id_of("Slow One")))
        .await;
    assert_eq!(r.json()["html"]["status"], "timed_out", "{}", r.body);
    // The time-out took all ten starts: the next message is refused as busy
    // (with one start per time-out, it would time out too).
    let r = ada
        .get(&format!("/api/v1/mail/messages/{}/body", id_of("Slow Two")))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["html"]["status"], "busy", "{}", r.body);
}

/// A worker that allocates past its memory limit is stopped by it: on Linux
/// by `RLIMIT_DATA`, elsewhere by the capped allocator.
#[tokio::test]
async fn a_worker_past_its_memory_limit_is_stopped() {
    let _timed = MACHINE.read().await;
    let mut limits = small_limits();
    limits.html_time_budget = Duration::from_secs(20);
    let started = Instant::now();
    let r = sanitize_html(&helper(&["allocate"]), input("<p>x</p>"), &limits)
        .await
        .unwrap();
    assert_eq!(r, Err(HtmlProblem::TooComplex));
    // Stopped by the limit, not by the clock.
    assert!(started.elapsed() < Duration::from_secs(10));
    // The real worker under the same limit still sanitises an ordinary message.
    let r = sanitize_html(&real(), input("<p>fine</p>"), &limits)
        .await
        .unwrap();
    assert_eq!(r.unwrap().html, "<p>fine</p>");
}

/// Linux: the worker runs with the operating-system limits it was given.
/// (Written for CI on Linux; skipped on other platforms, where the limit is
/// the capped allocator, tested above.)
#[tokio::test]
async fn linux_workers_run_under_rlimits() {
    if !cfg!(target_os = "linux") {
        eprintln!(
            "SKIPPED linux_workers_run_under_rlimits: the RLIMIT_* path exists only on Linux"
        );
        return;
    }
    let limits = small_limits();
    let r = sanitize_html(&helper(&["report-limits"]), input("<p>x</p>"), &limits)
        .await
        .unwrap()
        .unwrap();
    let limit = |name: &str| -> (String, String) {
        let line = r
            .html
            .lines()
            .find(|l| l.starts_with(name))
            .unwrap_or_else(|| panic!("{name} in {}", r.html));
        let mut fields = line[name.len()..].split_whitespace();
        (
            fields.next().unwrap().to_owned(),
            fields.next().unwrap().to_owned(),
        )
    };
    let memory = (64u64 * 1024 * 1024).to_string();
    assert_eq!(limit("Max data size"), (memory.clone(), memory));
    let space =
        (64u64 * 1024 * 1024 + wemailit_core::html_worker::ADDRESS_SPACE_HEADROOM).to_string();
    assert_eq!(limit("Max address space"), (space.clone(), space));
    assert_eq!(limit("Max core file size"), ("0".into(), "0".into()));
    assert_eq!(limit("Max file size"), ("0".into(), "0".into()));
    assert_eq!(limit("Max open files"), ("16".into(), "16".into()));
    let (cpu, _) = limit("Max cpu time");
    assert!(cpu.parse::<u64>().unwrap() <= 3, "{cpu}");
    // The hardening before the limits: non-dumpable (no core dump, also not
    // to a piped core_pattern), no mapping in any dump, and the kernel's
    // preferred out-of-memory victim.
    let field = |name: &str| -> String {
        r.html
            .lines()
            .find_map(|l| l.strip_prefix(name))
            .unwrap_or_else(|| panic!("{name} in {}", r.html))
            .trim()
            .to_owned()
    };
    assert_eq!(
        field("Dumpable:"),
        "0",
        "the worker is still dumpable: PR_SET_DUMPABLE failed (report: {})",
        r.html
    );
    assert_eq!(
        field("OomScoreAdj:"),
        "1000",
        "the worker is not the preferred out-of-memory victim: writing \
         /proc/self/oom_score_adj failed (report: {})",
        r.html
    );
    assert_eq!(
        u64::from_str_radix(&field("CoredumpFilter:"), 16).ok(),
        Some(0),
        "writing /proc/self/coredump_filter failed (report: {})",
        r.html
    );
}

/// Linux: an allocation past `RLIMIT_DATA` aborts the worker (`SIGABRT`, as
/// Rust does on a failed allocation) well before the clock: proof that the
/// kernel enforces `RLIMIT_DATA` (the `allocate` mode stays far below the
/// 1 GiB of address-space headroom, so `RLIMIT_AS` cannot be what stops it).
#[test]
fn linux_rlimit_data_stops_an_allocation_with_sigabrt() {
    let _timed = MACHINE.blocking_read();
    #[cfg(target_os = "linux")]
    {
        use std::io::Write as _;
        use std::os::unix::process::ExitStatusExt;
        let mut child = Command::new(HELPER)
            .arg("allocate")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin
            .write_all(&wemailit_core::html_worker::html_worker_preamble(
                64 * 1024 * 1024,
                10,
            ))
            .unwrap();
        drop(stdin);
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if started.elapsed() > Duration::from_secs(10) {
                let _ = child.kill();
                panic!("the allocating worker ran 10 s under a 64 MiB RLIMIT_DATA");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(
            status.signal(),
            Some(6),
            "expected SIGABRT from a failed allocation, got {status}. Exit status 0 means \
             it allocated 400 MiB under a 64 MiB RLIMIT_DATA: the kernel does not enforce \
             RLIMIT_DATA (Linux before 4.7, or booted with ignore_rlimit_data), so only \
             RLIMIT_AS (the limit plus 1 GiB) bounds the worker"
        );
    }
    #[cfg(not(target_os = "linux"))]
    eprintln!("SKIPPED linux_rlimit_data_stops_an_allocation_with_sigabrt: Linux only");
}

/// Linux: the worker inherits no file descriptor but its standard streams,
/// though the process that starts it holds a listening socket and an open
/// SQLite database (and the test runtime's own descriptors).
#[tokio::test]
async fn linux_workers_inherit_only_their_standard_streams() {
    if !cfg!(target_os = "linux") {
        eprintln!("SKIPPED linux_workers_inherit_only_their_standard_streams: Linux only");
        return;
    }
    let dir = TempDir::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let db = rusqlite::Connection::open(dir.path().join("held.db")).unwrap();
    db.execute_batch("CREATE TABLE t (x); INSERT INTO t VALUES (1);")
        .unwrap();
    let r = sanitize_html(&helper(&["report-fds"]), input("<p>x</p>"), &small_limits())
        .await
        .unwrap()
        .unwrap();
    let fds: Vec<u32> = r
        .html
        .lines()
        .filter_map(|l| l.split(" -> ").next()?.parse().ok())
        .collect();
    assert_eq!(
        fds,
        [0, 1, 2],
        "the worker holds more than its standard streams; every descriptor it has: \n{}",
        r.html
    );
    drop((listener, db));
}

/// Whether process `pid` has ended: gone, or a zombie (it ran out; only its
/// parent, here init, has not reaped it yet).
fn process_ended(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Err(_) => true,
        // The state follows the parenthesised command name.
        Ok(stat) => stat
            .rsplit_once(')')
            .is_some_and(|(_, rest)| rest.trim_start().starts_with(['Z', 'X'])),
    }
}

/// Linux: a worker whose parent is killed (so no wall-clock kill comes) and
/// that spins after applying its limits is ended by its CPU limit (soft 2 s,
/// hard 3 s here) within that limit plus a margin.
#[test]
fn linux_a_worker_outliving_its_parent_ends_at_its_cpu_limit() {
    let _timed = MACHINE.blocking_read();
    if !cfg!(target_os = "linux") {
        eprintln!("SKIPPED linux_a_worker_outliving_its_parent_ends_at_its_cpu_limit: Linux only");
        return;
    }
    let dir = TempDir::new();
    let preamble = dir.path().join("preamble");
    std::fs::write(
        &preamble,
        wemailit_core::html_worker::html_worker_preamble(64 * 1024 * 1024, 2),
    )
    .unwrap();
    // The parent: a shell that starts the worker in the background and waits.
    // The worker inherits the shell's standard output, a pipe to this test.
    let mut parent = Command::new("sh")
        .args([
            "-c",
            "\"$0\" spin-limited < \"$1\" & wait",
            HELPER,
            preamble.to_str().unwrap(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // The worker prints its pid once its limits apply. It cannot write a pid
    // file by then: the limits forbid writing to files (RLIMIT_FSIZE 0).
    let mut out = std::io::BufReader::new(parent.stdout.take().unwrap());
    let (said, hears) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = std::io::BufRead::read_line(&mut out, &mut line);
        let _ = said.send(line);
        // Keep the pipe open, so the worker never gets SIGPIPE.
        std::thread::sleep(Duration::from_secs(60));
    });
    let line = hears
        .recv_timeout(Duration::from_secs(30))
        .expect("the spinning worker did not start within 30 s");
    let pid: u32 = line.trim().parse().unwrap_or_else(|_| {
        panic!("the spinning worker ended before its limits applied (it printed {line:?})")
    });
    let limited = Instant::now();
    parent.kill().unwrap();
    parent.wait().unwrap();
    let margin = Duration::from_secs(3 + 5);
    while !process_ended(pid) {
        assert!(
            limited.elapsed() < margin,
            "worker {pid} still runs {:?} after applying a 2 s CPU limit (hard 3 s) with its \
             parent killed: RLIMIT_CPU did not end it",
            limited.elapsed()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Signs Ada in with Mailbox Login and syncs her accounts (as in
/// `html_mail.rs`).
async fn mailbox_user(s: &common::TestServer) -> common::Client<'_> {
    let mut c = s.client();
    let r = c.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    for a in accounts.as_array().unwrap() {
        let path = format!("/api/v1/mail/accounts/{}/sync", a["id"].as_str().unwrap());
        let r = c.send(Method::POST, &path, None, &[]).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    c
}

/// Every INBOX message as (subject, id) (as in `html_mail.rs`).
async fn inbox(c: &mut common::Client<'_>) -> Vec<(String, String)> {
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let account = accounts[0]["id"].as_str().unwrap().to_owned();
    let folders = c
        .get(&format!("/api/v1/mail/accounts/{account}/folders"))
        .await
        .json();
    let inbox = folders
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["role"] == "inbox")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let page = c
        .get(&format!("/api/v1/mail/folders/{inbox}/conversations"))
        .await
        .json();
    let mut out = Vec::new();
    for item in page["items"].as_array().unwrap() {
        let path = format!(
            "/api/v1/mail/conversations/{}",
            item["id"].as_str().unwrap()
        );
        let conv = c.get(&path).await.json();
        for m in conv["messages"].as_array().unwrap() {
            out.push((
                m["subject"].as_str().unwrap_or_default().to_owned(),
                m["id"].as_str().unwrap().to_owned(),
            ));
        }
    }
    out
}

/// Whether process `pid` still exists (a zombie counts: it was not reaped).
fn process_exists(pid: u32) -> Option<bool> {
    if cfg!(target_os = "linux") {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok();
        return Some(stat.is_some());
    }
    if cfg!(windows) {
        let out = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        return Some(text.contains(&format!("\"{pid}\"")));
    }
    None
}

/// Through the server: a worker that never answers is killed at the
/// deadline, reaped, its message shown as text with the notice, and its
/// display slots (one per person here) are given back for the next message.
#[tokio::test]
async fn a_killed_worker_is_reaped_and_gives_back_its_slots() {
    let _timed = MACHINE.read().await;
    let dir = TempDir::new();
    let pid_file = dir.path().join("worker.pid");
    let pid_arg = pid_file.to_str().unwrap().to_owned();
    let (fake, s) = mailfake::start_with_mail(move |mut o| {
        o.html_worker = helper(&["spin", &pid_arg]);
        o.limits.html_time_budget = Duration::from_millis(300);
        o.limits.max_html_renders = 2;
        o.limits.max_html_renders_per_owner = 1;
        o
    })
    .await;
    for (i, subject) in ["Spinning One", "Spinning Two"].iter().enumerate() {
        let raw = format!(
            "Message-ID: <spin-{i}@example.net>\r\nFrom: a@example.net\r\nTo: {ADA}\r\n\
             Subject: {subject}\r\nMIME-Version: 1.0\r\nContent-Type: text/html; \
             charset=utf-8\r\n\r\n<p>Hello</p>\r\n"
        );
        fake.add_raw_message("INBOX", raw.as_bytes());
    }
    let mut ada = mailbox_user(&s).await;
    let listed = inbox(&mut ada).await;
    let id_of = |subject: &str| -> String {
        listed
            .iter()
            .find(|(s, _)| s == subject)
            .unwrap_or_else(|| panic!("{subject} is listed"))
            .1
            .clone()
    };
    for subject in ["Spinning One", "Spinning Two"] {
        let id = id_of(subject);
        let _ = std::fs::remove_file(&pid_file);
        let started = Instant::now();
        let r = ada.get(&format!("/api/v1/mail/messages/{id}/body")).await;
        let took = started.elapsed();
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        // Not busy: the first worker's slot was given back.
        assert_eq!(
            r.json()["html"]["status"],
            "timed_out",
            "{subject}: {}",
            r.body
        );
        assert!(took < Duration::from_secs(5), "{subject} took {took:?}");
        let pid: u32 = std::fs::read_to_string(&pid_file)
            .expect("the worker wrote its pid")
            .trim()
            .parse()
            .unwrap();
        match process_exists(pid) {
            Some(exists) => assert!(!exists, "worker {pid} is still there"),
            None => eprintln!("cannot check for leftover processes on this platform"),
        }
    }
}
