//! The HTML mail worker (`wemailit_core::html_worker`): the server binary's
//! own `html-worker` sanitises the shared corpus exactly as the sanitiser does
//! in-process; the subcommand is hidden and refuses anything but one request;
//! and a misbehaving worker (`test-support/html_worker_helper.rs`, a test-only
//! binary) is stopped, mapped to the right outcome and reaped, and its display
//! slots are given back.

mod common;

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

#[tokio::test]
async fn the_corpus_comes_out_of_the_worker_as_in_process() {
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
    let mut shown = 0;
    let mut images = 0;
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let html = HtmlInput {
            html: case_html(case),
            inline: inline.clone(),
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

/// What a worker that misbehaves this way comes to.
#[tokio::test]
async fn a_misbehaving_worker_is_mapped_to_an_outcome() {
    let limits = small_limits();
    let ok = Ok(SafeHtml {
        html: "<p>from the helper</p>".into(),
        remote_images_blocked: 0,
        images_removed: 0,
    });
    // The helper's valid answer is accepted: the path works.
    let r = sanitize_html(&helper(&["valid"]), input("<p>x</p>"), &limits)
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
        let started = Instant::now();
        let r = sanitize_html(&helper(&[mode]), input("<p>x</p>"), &limits)
            .await
            .unwrap();
        let took = started.elapsed();
        assert_eq!(r, Err(expected), "{mode}");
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
    let err = sanitize_html(&missing, input("<p>x</p>"), &limits)
        .await
        .unwrap_err();
    assert!(matches!(err, wemailit_core::Error::Busy(_)), "{err}");
}

/// A worker that allocates past its memory limit is stopped by it: on Linux
/// by `RLIMIT_DATA`, elsewhere by the capped allocator.
#[tokio::test]
async fn a_worker_past_its_memory_limit_is_stopped() {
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
