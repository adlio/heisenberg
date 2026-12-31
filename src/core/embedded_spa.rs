//! Embedded SPA handle

use std::path::{Path, PathBuf};

/// Handle to an embedded SPA's assets and configuration
///
/// Created by the `embed_spa!` macro. Pass this to `Heisenberg::route()` to configure routing.
#[derive(Debug, Clone)]
pub struct EmbeddedSpa {
    /// Path to the SPA directory or build output directory (also used as embed registry key)
    pub(crate) spa_dir: PathBuf,
    /// Subdirectory containing built assets (e.g., "dist", "build")
    pub(crate) build_subdir: String,
    /// Optional SPA name when resolved from `heisenberg.toml` (`embed_spa!("name")`)
    pub(crate) spa_name: Option<String>,
    /// Whether this SPA was resolved from a `heisenberg.toml` entry (single or named)
    pub(crate) from_config: bool,
    /// Compile-time relative path from `CARGO_MANIFEST_DIR` to the directory containing `heisenberg.toml`
    pub(crate) config_dir: Option<PathBuf>,
}

impl EmbeddedSpa {
    /// Create a new embedded SPA handle
    #[doc(hidden)]
    pub fn new(spa_dir: impl Into<PathBuf>, build_subdir: impl Into<String>) -> Self {
        Self {
            spa_dir: spa_dir.into(),
            build_subdir: build_subdir.into(),
            spa_name: None,
            from_config: false,
            config_dir: None,
        }
    }

    /// Create an embedded SPA handle carrying `heisenberg.toml` identity and config root metadata.
    #[doc(hidden)]
    pub fn with_config(
        output_dir: impl Into<PathBuf>,
        spa_name: Option<&str>,
        config_dir: Option<&str>,
    ) -> Self {
        Self {
            spa_dir: output_dir.into(),
            build_subdir: String::new(),
            spa_name: spa_name.map(String::from),
            from_config: config_dir.is_some(),
            config_dir: config_dir.map(PathBuf::from),
        }
    }

    /// Get the full path to the build directory
    pub(crate) fn build_path(&self) -> PathBuf {
        if self.build_subdir.is_empty() {
            self.spa_dir.clone()
        } else {
            self.spa_dir.join(&self.build_subdir)
        }
    }

    /// Optional SPA name from `embed_spa!("name")`
    pub(crate) fn spa_name(&self) -> Option<&str> {
        self.spa_name.as_deref()
    }

    /// Optional compile-time relative path to the directory containing `heisenberg.toml`
    pub(crate) fn config_dir(&self) -> Option<&Path> {
        self.config_dir.as_deref()
    }

    /// Get the SPA directory path (for testing)
    #[doc(hidden)]
    pub fn spa_dir(&self) -> &PathBuf {
        &self.spa_dir
    }

    /// Get the build subdirectory (for testing)
    #[doc(hidden)]
    pub fn build_subdir(&self) -> &str {
        &self.build_subdir
    }
}
