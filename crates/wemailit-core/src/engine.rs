//! The engine handle that front-ends (desktop shell, HTTP server) hold on to.

use serde::Serialize;

/// Static information about the running engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EngineInfo {
    /// Product name, e.g. `WeMailIt`.
    pub name: &'static str,
    /// Engine version (the `wemailit-core` crate version).
    pub version: &'static str,
}

/// Handle to the mail engine.
///
/// Today it carries no state; accounts, connections and the local cache will
/// hang off it as they are implemented.
#[derive(Debug, Clone, Default)]
pub struct Engine {
    _private: (),
}

impl Engine {
    /// Creates a new engine handle.
    pub fn new() -> Self {
        Self::default()
    }

    /// The engine version (the `wemailit-core` crate version).
    pub fn version(&self) -> &'static str {
        crate::VERSION
    }

    /// Name and version of the engine.
    pub fn info(&self) -> EngineInfo {
        EngineInfo {
            name: crate::PRODUCT_NAME,
            version: self.version(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_matches_crate_version() {
        let engine = Engine::new();
        assert_eq!(engine.version(), env!("CARGO_PKG_VERSION"));
        assert_eq!(engine.info().name, "WeMailIt");
    }
}
