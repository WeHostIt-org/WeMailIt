//! Builds that must never run as the app.
//!
//! **Development mode in a release build.** Tauri decides at compile time
//! whether the window loads the embedded UI or the development server
//! (`build.devUrl`, `http://localhost:5173`): without its `custom-protocol` Cargo
//! feature, `tauri::is_dev()` is true and `generate_context!` points the window
//! at the development server. The Tauri CLI enables that feature for `tauri
//! build`; plain `cargo build --release -p wemailit-desktop` does not, so such a
//! binary would load whatever answers on `localhost:5173` and give it the app's
//! commands. A non-debug build in development mode therefore refuses to start
//! ([`BuildRefusal::DevelopmentServer`]) before Tauri opens any window. Build a
//! release binary that embeds the UI with `--features custom-protocol` (this
//! crate's feature, which enables Tauri's) or with the Tauri CLI. `build.rs`
//! also prints a warning when it compiles such a build.
//!
//! **Test code.** A build with the engine's `test-support` feature (the fake mail
//! servers and test trust roots, enabled only as a dev-dependency for tests)
//! refuses to start too ([`BuildRefusal::TestSupport`]), whatever the profile.
//! The HTML mail helper mode of the executable is not affected: the integration
//! tests start it.

/// Why this executable refuses to start as the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildRefusal {
    /// A non-debug build that would load the UI from the development server.
    DevelopmentServer,
    /// Built with the engine's test-only code.
    TestSupport,
}

impl BuildRefusal {
    /// Fixed text for standard error and the log.
    pub fn message(self) -> &'static str {
        match self {
            Self::DevelopmentServer => {
                "This WeMailIt build loads its window from the development server and must not \
                 run as a release. Build it with `cargo build --release -p wemailit-desktop \
                 --features custom-protocol` or with the Tauri CLI."
            }
            Self::TestSupport => {
                "This WeMailIt build contains test-only code and must not run. Build it \
                 without the engine's test-support feature."
            }
        }
    }
}

/// The decision, from the facts of a build: `debug_assertions` (a debug build),
/// `dev` (`tauri::is_dev()`) and `test_support` (the engine's marker).
pub fn decide(debug_assertions: bool, dev: bool, test_support: bool) -> Option<BuildRefusal> {
    if test_support {
        Some(BuildRefusal::TestSupport)
    } else if dev && !debug_assertions {
        Some(BuildRefusal::DevelopmentServer)
    } else {
        None
    }
}

/// Whether this build refuses to start as the app.
pub fn refusal() -> Option<BuildRefusal> {
    decide(
        cfg!(debug_assertions),
        tauri::is_dev(),
        wemailit_core::TEST_SUPPORT.is_some(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_build_in_development_mode_is_refused() {
        assert_eq!(
            decide(false, true, false),
            Some(BuildRefusal::DevelopmentServer)
        );
        // A release build with the UI embedded runs.
        assert_eq!(decide(false, false, false), None);
        // Debug builds may use the development server.
        assert_eq!(decide(true, true, false), None);
        assert_eq!(decide(true, false, false), None);
    }

    #[test]
    fn test_code_is_refused_in_every_build() {
        for (debug, dev) in [(true, true), (true, false), (false, true), (false, false)] {
            assert_eq!(decide(debug, dev, true), Some(BuildRefusal::TestSupport));
        }
    }

    /// The unit tests are built with the engine's test-support feature (a
    /// dev-dependency), so this very build refuses to start as the app.
    #[test]
    fn this_test_build_would_refuse() {
        assert_eq!(refusal(), Some(BuildRefusal::TestSupport));
        assert!(BuildRefusal::DevelopmentServer
            .message()
            .contains("custom-protocol"));
    }
}
