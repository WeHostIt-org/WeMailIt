//! The HTML mail helper process inside the desktop executable.
//!
//! As in `wemailit-server`, the app runs its own executable with the hidden
//! argument `html-worker` for every HTML message it sanitises
//! (`HtmlWorker::Process`, see "Containment" in `docs/development.md`). `main`
//! checks for it before Tauri starts ([`classify`]) and then runs [`run`]: one
//! request on standard input, one response on standard output, nothing else (no
//! window, no logging, no data directory, no Credential Manager, no network).
//!
//! The server's glue (`html_worker` in `crates/wemailit-server/src/main.rs`) is
//! private to the server binary, so the few lines are repeated here.
//!
//! A release build is a Windows GUI-subsystem program (no console window). That
//! does not matter to the worker: the engine starts it with piped standard input
//! and output (`STARTF_USESTDHANDLES`), which a GUI program inherits like any
//! other, and with `CREATE_NO_WINDOW`.

use std::ffi::{OsStr, OsString};
use std::io::IsTerminal;
use std::process::ExitCode;

use wemailit_core::WorkerCommand;

/// The hidden argument that starts an HTML mail worker.
pub const HTML_WORKER: &str = "html-worker";

/// Whether the binary gives workers a capped allocator (`src/main.rs`): on
/// every platform but Linux, where the operating system limits them.
pub const HOST_HEAP_LIMIT: bool = cfg!(not(target_os = "linux"));

/// What a command line asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Invocation {
    /// Start the app.
    App,
    /// Be an HTML mail worker.
    Worker,
    /// `html-worker` with more arguments: refused.
    WorkerWithArguments,
}

/// Classifies a command line (including the program name, as from
/// [`std::env::args_os`]).
pub fn classify(args: impl IntoIterator<Item = OsString>) -> Invocation {
    let mut args = args.into_iter().skip(1);
    if args.next().as_deref() != Some(OsStr::new(HTML_WORKER)) {
        return Invocation::App;
    }
    if args.next().is_some() {
        Invocation::WorkerWithArguments
    } else {
        Invocation::Worker
    }
}

/// The command the engine starts workers with: this executable and
/// `html-worker`.
///
/// # Errors
///
/// When the path of the running executable cannot be found.
pub fn command() -> std::io::Result<WorkerCommand> {
    WorkerCommand::current_exe(HTML_WORKER)
}

/// The worker: refuses extra arguments and a terminal on standard input
/// ([`wemailit_core::html_worker::EXIT_BAD_REQUEST`]), otherwise serves one
/// request with `heap_limit` (the capped allocator's setter where the operating
/// system gives no memory limit).
pub fn run(invocation: Invocation, heap_limit: Option<&dyn Fn(u64) -> bool>) -> ExitCode {
    if invocation == Invocation::WorkerWithArguments {
        eprintln!("{HTML_WORKER} takes no arguments");
        return ExitCode::from(wemailit_core::html_worker::EXIT_BAD_REQUEST);
    }
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        eprintln!("{HTML_WORKER} is started by WeMailIt itself; it is not a command");
        return ExitCode::from(wemailit_core::html_worker::EXIT_BAD_REQUEST);
    }
    ExitCode::from(wemailit_core::html_worker_main(
        stdin,
        std::io::stdout().lock(),
        heap_limit,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn the_worker_argument_is_recognised_and_extra_arguments_are_refused() {
        assert_eq!(classify(args(&["wemailit-desktop"])), Invocation::App);
        assert_eq!(classify(args(&[])), Invocation::App);
        assert_eq!(
            classify(args(&["wemailit-desktop", "html-worker"])),
            Invocation::Worker
        );
        assert_eq!(
            classify(args(&["wemailit-desktop", "html-worker", "--x"])),
            Invocation::WorkerWithArguments
        );
        assert_eq!(
            classify(args(&["wemailit-desktop", "html-worker", ""])),
            Invocation::WorkerWithArguments
        );
        // Only as the first argument, and exactly.
        assert_eq!(
            classify(args(&["wemailit-desktop", "--x", "html-worker"])),
            Invocation::App
        );
        assert_eq!(
            classify(args(&["wemailit-desktop", "HTML-WORKER"])),
            Invocation::App
        );
    }

    #[test]
    fn extra_arguments_exit_with_bad_request() {
        // Returns before touching standard input.
        let code = run(Invocation::WorkerWithArguments, None);
        assert_eq!(
            format!("{code:?}"),
            format!(
                "{:?}",
                ExitCode::from(wemailit_core::html_worker::EXIT_BAD_REQUEST)
            )
        );
    }

    /// On Linux the engine starts the running image (`/proc/self/exe`), not the
    /// path the app was started from; elsewhere that path.
    #[test]
    fn the_command_is_this_executable_with_the_argument() {
        let command = command().unwrap();
        #[cfg(target_os = "linux")]
        assert_eq!(
            command.program,
            std::path::PathBuf::from(wemailit_core::html_worker::LINUX_RUNNING_IMAGE)
        );
        #[cfg(not(target_os = "linux"))]
        assert_eq!(command.program, std::env::current_exe().unwrap());
        assert_eq!(command.args, vec![OsString::from(HTML_WORKER)]);
    }
}
