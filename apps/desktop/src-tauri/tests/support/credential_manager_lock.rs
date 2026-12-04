//! One test at a time on this machine uses the real Windows Credential Manager.
//!
//! Windows Credential Manager loses writes and brings deleted entries back when
//! its calls overlap, also calls from different processes on different target
//! names, while every call reports success (see "Secret Store Contract" in
//! `docs/development.md`). `secrets.rs` keeps the calls of one process apart, but
//! the tests that use the real Credential Manager run in several processes: this
//! crate's test binaries, and the test runs of other checkouts on the same
//! machine at the same moment. With the account removal test of
//! `account_commands` running in one process and the concurrency test of
//! `secrets.rs` in another, the concurrency test found a deleted entry back in 4
//! of 16 runs (none of 12 alone, none of 25 with this lock). So each such test
//! holds this lock, machine-wide, from before its first Credential Manager call
//! to its end.
//!
//! The lock is a listening socket on a fixed loopback port: only one socket can
//! be bound to it at a time, Windows frees it when the process ends (also when it
//! crashes), and it needs no file. Shared by the integration tests and the unit
//! tests of `secrets.rs` (with `#[path]`).

use std::net::{Ipv4Addr, SocketAddrV4, TcpListener};
use std::time::{Duration, Instant};

/// The loopback port that is the lock: below Windows' dynamic port range, and
/// outside the ranges Windows reserves on the development machines.
const PORT: u16 = 47_613;

/// How long a test waits for the lock before it fails, saying why.
const WAIT_AT_MOST: Duration = Duration::from_secs(600);

/// How often a waiting test tries again.
const RETRY: Duration = Duration::from_millis(25);

/// The machine-wide lock, held until dropped.
#[must_use = "the lock is released as soon as this is dropped"]
pub struct CredentialManagerLock {
    _socket: TcpListener,
}

/// Waits for and takes the lock. Do not call it while holding it (it would
/// wait for itself, then fail).
///
/// # Panics
///
/// When the port cannot be bound for another reason than being in use, or it
/// stays in use for [`WAIT_AT_MOST`].
pub fn credential_manager_lock() -> CredentialManagerLock {
    let started = Instant::now();
    loop {
        match TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, PORT)) {
            Ok(socket) => return CredentialManagerLock { _socket: socket },
            Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => {
                assert!(
                    started.elapsed() < WAIT_AT_MOST,
                    "the Credential Manager test lock (127.0.0.1:{PORT}) stayed taken for \
                     {WAIT_AT_MOST:?}; is another program listening on that port?"
                );
                std::thread::sleep(RETRY);
            }
            Err(err) => panic!(
                "the Credential Manager test lock (127.0.0.1:{PORT}) could not be taken: {err}"
            ),
        }
    }
}
