//! A directory nothing can be renamed in or removed from, also for root.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

/// Takes the write permission from a directory until dropped.
///
/// Root ignores permissions (the CI container's tests run as root), so on
/// Linux the calling thread also gives up `CAP_DAC_OVERRIDE`, the capability
/// behind that, until the guard drops. Capabilities belong to one thread, and
/// threads it starts take them over: other tests are unaffected.
pub struct ReadOnlyDir {
    dir: PathBuf,
    #[cfg(target_os = "linux")]
    before: rustix::thread::CapabilitySets,
}

impl ReadOnlyDir {
    pub fn new(dir: &Path) -> Self {
        set_mode(dir, 0o500).unwrap();
        #[cfg(target_os = "linux")]
        let before = {
            use rustix::thread::{capabilities, set_capabilities, CapabilitySet};
            let before = capabilities(None).unwrap();
            let mut without = before;
            without.effective.remove(CapabilitySet::DAC_OVERRIDE);
            set_capabilities(None, without).unwrap();
            before
        };
        let guard = Self {
            dir: dir.to_owned(),
            #[cfg(target_os = "linux")]
            before,
        };
        let probe = dir.join("read-only-probe");
        assert!(
            std::fs::write(&probe, b"").is_err(),
            "{} can still be written to",
            dir.display()
        );
        guard
    }
}

impl Drop for ReadOnlyDir {
    /// Never panics: a failed assertion that drops the guard must be reported,
    /// not turned into an abort that hides the file's other tests.
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        if let Err(e) = rustix::thread::set_capabilities(None, self.before) {
            eprintln!("restoring the thread's capabilities failed: {e}");
        }
        if let Err(e) = set_mode(&self.dir, 0o700) {
            eprintln!("restoring {} failed: {e}", self.dir.display());
        }
    }
}

fn set_mode(dir: &Path, mode: u32) -> std::io::Result<()> {
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode))
}
