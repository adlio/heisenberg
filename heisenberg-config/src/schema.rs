//! Configuration file structures for `heisenberg.toml`.

use crate::package_manager::infer_output_dir;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Root configuration structure loaded from `heisenberg.toml`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct HeisenbergConfig {
    /// Optional Rust backend configuration (escape hatch for non-root crates and workspaces)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<BackendConfig>,
    /// SPA configurations (supports both single `[spa]` and array `[[spa]]`)
    #[serde(default)]
    pub spa: SpaConfigOrArray,
}

/// Optional Rust backend target configuration for `[backend]` in `heisenberg.toml`.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct BackendConfig {
    /// Directory containing the backend `Cargo.toml` (relative to `heisenberg.toml`).
    ///
    /// When set, `cargo` runs with this directory as its working directory so
    /// `.cargo/config.toml`, `rust-toolchain.toml`, and `.env` inside it are honored.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<PathBuf>,
    /// Cargo workspace package name (`cargo ... -p <package>`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    /// Cargo binary target name (`cargo ... --bin <bin>`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bin: Option<String>,
}

/// Supports both single `[spa]` and multiple `[[spa]]` configurations.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(untagged)]
pub enum SpaConfigOrArray {
    /// Single SPA configuration
    Single(SpaConfig),
    /// Multiple SPA configurations
    Multiple(Vec<SpaConfig>),
    /// No SPA configuration
    #[default]
    None,
}

/// Configuration for a single frontend SPA.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpaConfig {
    /// Optional name for the SPA (used with `embed_spa!("name")`)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Directory containing `package.json`
    pub working_dir: PathBuf,
    /// Directory containing built assets (inferred from `working_dir` when omitted)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_dir: Option<PathBuf>,
    /// Command to start dev server (default: inferred from `package.json`)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dev_command: Option<String>,
    /// Command to build assets (default: inferred from `package.json`)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build_command: Option<String>,
    /// Dev server URL (default: inferred from config files)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dev_server: Option<String>,
}

impl SpaConfig {
    /// Resolve `output_dir` relative to `config_dir`, inferring it from `working_dir`
    /// if `output_dir` was omitted from `heisenberg.toml`.
    ///
    /// Returns a path relative to `config_dir` when `working_dir`/`output_dir` is relative.
    pub fn resolved_output_dir(&self, config_dir: &Path) -> PathBuf {
        if let Some(output_dir) = &self.output_dir {
            return output_dir.clone();
        }
        let abs_working = if self.working_dir.is_absolute() {
            self.working_dir.clone()
        } else {
            config_dir.join(&self.working_dir)
        };
        let inferred = infer_output_dir(&abs_working);
        let subdir = inferred
            .strip_prefix(&abs_working)
            .unwrap_or(inferred.as_path());
        self.working_dir.join(subdir)
    }
}

impl HeisenbergConfig {
    /// Load configuration from a `heisenberg.toml` file.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, String> {
        let content =
            std::fs::read_to_string(path).map_err(|e| format!("Failed to read config: {}", e))?;
        toml::from_str(&content).map_err(|e| format!("Failed to parse config: {}", e))
    }

    /// Get all SPA configurations as a vector.
    pub fn spas(&self) -> Vec<&SpaConfig> {
        match &self.spa {
            SpaConfigOrArray::Single(spa) => vec![spa],
            SpaConfigOrArray::Multiple(spas) => spas.iter().collect(),
            SpaConfigOrArray::None => vec![],
        }
    }

    /// Look up a SPA entry by optional name.
    ///
    /// - `None` matches only a single `[spa]` table (never `[[spa]]`).
    /// - `Some(name)` matches a single named `[spa]` or any `[[spa]]` with `name`.
    pub fn find_spa(&self, name: Option<&str>) -> Option<&SpaConfig> {
        match (name, &self.spa) {
            (None, SpaConfigOrArray::Single(spa)) => Some(spa),
            (Some(target), SpaConfigOrArray::Single(spa))
                if spa.name.as_deref() == Some(target) =>
            {
                Some(spa)
            }
            (Some(target), SpaConfigOrArray::Multiple(spas)) => {
                spas.iter().find(|spa| spa.name.as_deref() == Some(target))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn deserialize_single_spa_without_output_dir() {
        let config: HeisenbergConfig = toml::from_str(
            r#"
            [spa]
            working_dir = "./web"
            "#,
        )
        .unwrap();
        let spas = config.spas();
        assert_eq!(spas.len(), 1);
        assert_eq!(spas[0].working_dir, PathBuf::from("./web"));
        assert_eq!(spas[0].output_dir, None);
        assert!(config.backend.is_none());
    }

    #[test]
    fn deserialize_backend_and_multiple_spas() {
        let config: HeisenbergConfig = toml::from_str(
            r#"
            [backend]
            working_dir = "./api"
            package = "my-api"
            bin = "server"

            [[spa]]
            name = "app"
            working_dir = "./web"

            [[spa]]
            name = "admin"
            working_dir = "./admin"
            output_dir = "./admin/build"
            "#,
        )
        .unwrap();
        let backend = config.backend.as_ref().unwrap();
        assert_eq!(backend.working_dir, Some(PathBuf::from("./api")));
        assert_eq!(backend.package.as_deref(), Some("my-api"));
        assert_eq!(backend.bin.as_deref(), Some("server"));

        assert_eq!(config.spas().len(), 2);
        assert!(config.find_spa(None).is_none());
        assert_eq!(
            config.find_spa(Some("app")).unwrap().working_dir,
            PathBuf::from("./web")
        );
        assert_eq!(
            config.find_spa(Some("admin")).unwrap().output_dir,
            Some(PathBuf::from("./admin/build"))
        );
        assert!(config.find_spa(Some("missing")).is_none());
    }

    #[test]
    fn find_spa_single_table_named_and_unnamed() {
        let unnamed: HeisenbergConfig = toml::from_str("[spa]\nworking_dir = \"./web\"").unwrap();
        assert!(unnamed.find_spa(None).is_some());
        assert!(unnamed.find_spa(Some("web")).is_none());

        let named: HeisenbergConfig =
            toml::from_str("[spa]\nname = \"web\"\nworking_dir = \"./web\"").unwrap();
        assert!(named.find_spa(None).is_some());
        assert!(named.find_spa(Some("web")).is_some());
        assert!(named.find_spa(Some("other")).is_none());
    }

    #[test]
    fn resolved_output_dir_uses_explicit_or_infers() {
        let temp = TempDir::new().unwrap();
        let web = temp.path().join("web");
        fs::create_dir_all(&web).unwrap();
        fs::write(
            web.join("package.json"),
            r#"{"devDependencies":{"@sveltejs/kit":"2"}}"#,
        )
        .unwrap();

        let inferred = SpaConfig {
            name: None,
            working_dir: PathBuf::from("./web"),
            output_dir: None,
            dev_command: None,
            build_command: None,
            dev_server: None,
        };
        assert_eq!(
            inferred.resolved_output_dir(temp.path()),
            PathBuf::from("./web/build")
        );

        // Explicit output_dir wins
        let explicit = SpaConfig {
            output_dir: Some(PathBuf::from("./web/custom")),
            ..inferred
        };
        assert_eq!(
            explicit.resolved_output_dir(temp.path()),
            PathBuf::from("./web/custom")
        );
    }

    #[test]
    fn from_file_reads_and_reports_errors() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("heisenberg.toml");
        fs::write(&path, "[spa]\nworking_dir = \"./web\"\n").unwrap();
        assert_eq!(HeisenbergConfig::from_file(&path).unwrap().spas().len(), 1);

        fs::write(&path, "[spa").unwrap();
        assert!(HeisenbergConfig::from_file(&path)
            .unwrap_err()
            .contains("Failed to parse config"));

        assert!(
            HeisenbergConfig::from_file(temp.path().join("missing.toml"))
                .unwrap_err()
                .contains("Failed to read config")
        );
    }

    #[test]
    fn empty_config_defaults_to_none() {
        let config: HeisenbergConfig = toml::from_str("").unwrap();
        assert!(config.spas().is_empty());
        assert!(config.backend.is_none());
        assert!(config.find_spa(None).is_none());
    }
}
