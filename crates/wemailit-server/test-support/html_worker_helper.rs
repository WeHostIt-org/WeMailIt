//! A misbehaving HTML mail worker, for the containment tests in
//! `tests/html_worker.rs` only.
//!
//! It is built only with the engine's `test-support` feature (see
//! `Cargo.toml`: `required-features`), which only the server's
//! dev-dependencies enable and which refuses to build optimised, so it is
//! never built by `cargo build --release -p wemailit-server` and is not part
//! of the server binary. The real worker (`wemailit-server html-worker`) has no
//! such modes.
//!
//! `wemailit-test-html-worker <mode> [pid file]`: writes its process id to the
//! pid file if given, then:
//!
//! - `exit-early`: exits with status 7 without reading anything;
//! - `spin`: burns CPU forever without reading anything;
//! - `sleep`: sleeps forever without reading anything;
//!
//! and for the other modes reads the preamble and applies the same limits as
//! the real worker, reads the rest of its input, and then:
//!
//! - `allocate`: allocates and touches 16 MiB at a time up to 400 MiB (a
//!   worker with a lower memory limit is stopped on the way); if it gets
//!   through, it answers "survived the memory limit" so the test fails;
//! - `valid`: answers a valid frame with `<p>from the helper</p>`;
//! - `valid-then-fail`: the same, then exits with status 1;
//! - `garbage`: answers bytes that are not a frame;
//! - `truncated`: answers the first half of a valid frame;
//! - `oversized`: answers a frame header claiming 4 GiB and then data until
//!   the parent stops reading;
//! - `write-then-hang`: answers a valid frame and then sleeps forever;
//! - `report-limits`: answers `/proc/self/limits` (Linux) as the HTML.

use std::io::{Read, Write};
use std::process::ExitCode;
use std::time::Duration;

use wemailit_core::html_worker::{encode_html_response, html_worker_prepare};
use wemailit_core::SafeHtml;

// Only ever in a test build.
const _: () = assert!(wemailit_core::TEST_SUPPORT.is_some());

/// The same allocator limit as the server binary's worker (see its
/// `main.rs`).
#[cfg(not(target_os = "linux"))]
#[global_allocator]
static ALLOCATOR: cap::Cap<std::alloc::System> = cap::Cap::new(std::alloc::System, usize::MAX);

#[cfg(not(target_os = "linux"))]
fn set_heap_limit(bytes: u64) -> bool {
    usize::try_from(bytes).is_ok_and(|limit| ALLOCATOR.set_limit(limit).is_ok())
}

#[cfg(not(target_os = "linux"))]
const HEAP_LIMIT: Option<&dyn Fn(u64) -> bool> = Some(&set_heap_limit);
#[cfg(target_os = "linux")]
const HEAP_LIMIT: Option<&dyn Fn(u64) -> bool> = None;

fn shown(html: &str) -> Vec<u8> {
    encode_html_response(&Ok(SafeHtml {
        html: html.to_owned(),
        remote_images_blocked: 0,
        images_removed: 0,
    }))
}

fn forever() -> ! {
    loop {
        std::thread::sleep(Duration::from_secs(60));
    }
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap_or_default();
    if let Some(path) = args.next() {
        std::fs::write(path, std::process::id().to_string()).expect("pid file");
    }
    match mode.as_str() {
        "exit-early" => return ExitCode::from(7),
        "spin" => {
            let mut n: u64 = 0;
            loop {
                n = std::hint::black_box(n.wrapping_add(1));
            }
        }
        "sleep" => forever(),
        _ => {}
    }
    let mut stdin = std::io::stdin().lock();
    if html_worker_prepare(&mut stdin, HEAP_LIMIT).is_err() {
        return ExitCode::from(2);
    }
    let mut request = Vec::new();
    let _ = stdin.read_to_end(&mut request);
    let mut stdout = std::io::stdout().lock();
    let mut answer = |bytes: &[u8]| {
        let _ = stdout.write_all(bytes);
        let _ = stdout.flush();
    };
    match mode.as_str() {
        "allocate" => {
            let mut hold: Vec<Vec<u8>> = Vec::new();
            for _ in 0..25 {
                let mut chunk = vec![0u8; 16 << 20];
                for b in chunk.iter_mut().step_by(4096) {
                    *b = 1;
                }
                hold.push(std::hint::black_box(chunk));
            }
            std::hint::black_box(&hold);
            answer(&shown("survived the memory limit"));
        }
        "valid" => answer(&shown("<p>from the helper</p>")),
        "valid-then-fail" => {
            answer(&shown("<p>from the helper</p>"));
            return ExitCode::from(1);
        }
        "garbage" => answer(b"this is not a frame at all"),
        "truncated" => {
            let frame = shown("<p>a whole document, cut in the middle</p>");
            answer(&frame[..frame.len() / 2]);
        }
        "oversized" => {
            let mut head = b"WMHr".to_vec();
            head.extend_from_slice(&u32::MAX.to_le_bytes());
            answer(&head);
            let chunk = vec![b'x'; 1 << 20];
            // Until the parent stops reading (a broken pipe), at most 4 GiB.
            for _ in 0..4096 {
                if stdout_write(&chunk).is_err() {
                    break;
                }
            }
        }
        "write-then-hang" => {
            answer(&shown("<p>from the helper</p>"));
            forever();
        }
        "report-limits" => {
            let limits = std::fs::read_to_string("/proc/self/limits").unwrap_or_default();
            answer(&shown(&limits));
        }
        _ => return ExitCode::from(2),
    }
    ExitCode::SUCCESS
}

fn stdout_write(bytes: &[u8]) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    out.write_all(bytes)?;
    out.flush()
}
