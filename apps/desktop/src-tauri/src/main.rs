//! WeMailIt desktop entry point.
//!
//! Internal, not for people: `wemailit-desktop html-worker` is the HTML mail
//! helper process the app starts itself (`wemailit_desktop_lib::worker`).

// Hide the console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;

use wemailit_desktop_lib::worker::{self, Invocation};

/// The HTML mail worker's memory limit where the operating system gives none
/// (Linux uses `setrlimit`, see `wemailit_core::html_worker`): the system
/// allocator behind a counter, as in `wemailit-server`. Unlimited in the app;
/// the worker sets its limit before it reads its request, and an allocation past
/// it aborts the worker.
#[cfg(not(target_os = "linux"))]
#[global_allocator]
static ALLOCATOR: cap::Cap<std::alloc::System> = cap::Cap::new(std::alloc::System, usize::MAX);

/// Sets the worker's allocator limit ([`ALLOCATOR`]).
#[cfg(not(target_os = "linux"))]
fn set_heap_limit(bytes: u64) -> bool {
    usize::try_from(bytes).is_ok_and(|limit| ALLOCATOR.set_limit(limit).is_ok())
}

/// The allocator limit the worker gets: none on Linux (the operating system
/// limits it there).
#[cfg(not(target_os = "linux"))]
const HEAP_LIMIT: Option<&dyn Fn(u64) -> bool> = Some(&set_heap_limit);
#[cfg(target_os = "linux")]
const HEAP_LIMIT: Option<&dyn Fn(u64) -> bool> = None;

fn main() -> ExitCode {
    // Before anything else, and before Tauri: the worker does nothing but its
    // one request.
    match worker::classify(std::env::args_os()) {
        Invocation::App => {
            wemailit_desktop_lib::run();
            ExitCode::SUCCESS
        }
        invocation => worker::run(invocation, HEAP_LIMIT),
    }
}
