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
//! The refusal prints the engine's marker ([`wemailit_core::TEST_SUPPORT`]), as
//! the server's does: the marker text is then used by the code `main` runs, so
//! it is in every executable built with test-support, optimised or not, and
//! CI's search of the release binary for it means something. The HTML mail
//! helper mode of the executable is not affected: the integration tests start
//! it.

/// Why this executable refuses to start as the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildRefusal {
    /// A non-debug build that would load the UI from the development server.
    DevelopmentServer,
    /// Built with the engine's test-only code; the engine's marker
    /// ([`wemailit_core::TEST_SUPPORT`]).
    TestSupport(&'static str),
}

impl BuildRefusal {
    /// Fixed text for standard error and the log (with the engine's marker
    /// for [`BuildRefusal::TestSupport`]).
    pub fn message(self) -> String {
        match self {
            Self::DevelopmentServer => "This WeMailIt build loads its window from the \
                                        development server and must not run as a release. \
                                        Build it with `cargo build --release -p \
                                        wemailit-desktop --features custom-protocol` or with \
                                        the Tauri CLI."
                .to_owned(),
            Self::TestSupport(marker) => format!(
                "This WeMailIt build contains test-only code ({marker}) and must not run. \
                 Build it without the engine's test-support feature."
            ),
        }
    }
}

/// The decision, from the facts of a build: `debug_assertions` (a debug build),
/// `dev` (`tauri::is_dev()`) and `test_support` (the engine's marker, if any).
pub fn decide(
    debug_assertions: bool,
    dev: bool,
    test_support: Option<&'static str>,
) -> Option<BuildRefusal> {
    if let Some(marker) = test_support {
        Some(BuildRefusal::TestSupport(marker))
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
        wemailit_core::TEST_SUPPORT,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const MARKER: &str = "MARKER";

    #[test]
    fn a_release_build_in_development_mode_is_refused() {
        assert_eq!(
            decide(false, true, None),
            Some(BuildRefusal::DevelopmentServer)
        );
        // A release build with the UI embedded runs.
        assert_eq!(decide(false, false, None), None);
        // Debug builds may use the development server.
        assert_eq!(decide(true, true, None), None);
        assert_eq!(decide(true, false, None), None);
    }

    #[test]
    fn test_code_is_refused_in_every_build() {
        for (debug, dev) in [(true, true), (true, false), (false, true), (false, false)] {
            assert_eq!(
                decide(debug, dev, Some(MARKER)),
                Some(BuildRefusal::TestSupport(MARKER))
            );
        }
    }

    /// The unit tests are built with the engine's test-support feature (a
    /// dev-dependency), so this very build refuses to start as the app, and
    /// says so with the engine's marker: the text CI searches the release
    /// binary for is what the refusal prints.
    #[test]
    fn this_test_build_would_refuse_and_names_the_marker() {
        let marker = wemailit_core::TEST_SUPPORT.expect("built with test-support");
        assert_eq!(marker, "WEMAILIT-TEST-SUPPORT-BUILD-7c1e");
        let refusal = refusal().expect("refused");
        assert_eq!(refusal, BuildRefusal::TestSupport(marker));
        assert!(refusal.message().contains(marker), "{}", refusal.message());
        assert!(BuildRefusal::DevelopmentServer
            .message()
            .contains("custom-protocol"));
    }
}
