use anyhow::{bail, Context, Result};
use heisenberg::config::{BackendConfig, HeisenbergConfig, SpaConfig, SpaConfigOrArray};
use heisenberg_config::{
    discover_all_spa_dirs, discover_backend, rebase_relative_path, same_relative_path,
    DiscoveryOutcome,
};
use std::fs;
use std::path::{Path, PathBuf};

/// Run the init command in the current directory.
pub fn run() -> Result<()> {
    run_in_dir(Path::new("."))
}

/// Run the init command in the specified directory.
pub fn run_in_dir(base_dir: &Path) -> Result<()> {
    let config_path = base_dir.join("heisenberg.toml");

    if config_path.exists() {
        bail!("heisenberg.toml already exists");
    }

    let (config, backend_hint) = infer_config_in_dir(base_dir)?;

    let toml_content = toml::to_string_pretty(&config)?;
    fs::write(&config_path, toml_content).context("Failed to write heisenberg.toml")?;

    println!("✅ Created heisenberg.toml");
    if let Some(hint) = backend_hint {
        println!("ℹ️  {hint}");
    } else if config.backend.is_none() && config.spas().len() == 1 {
        println!("ℹ️  Note: single-SPA projects also work without heisenberg.toml — edit this file whenever you want to customize settings.");
    }
    Ok(())
}

/// Infer a complete `HeisenbergConfig` from `base_dir` (supporting arbitrary SPA folder names,
/// multiple SPAs, split repos, and virtual Cargo workspaces).
pub fn infer_config_in_dir(base_dir: &Path) -> Result<(HeisenbergConfig, Option<String>)> {
    let spa_dirs = match discover_all_spa_dirs(base_dir) {
        Ok(dirs) => dirs,
        Err(limit) => {
            bail!(
                "This directory has more than {} subdirectories, so automatic scanning stopped.\n\nPlease create heisenberg.toml manually, for example:\n\n[spa]\nworking_dir = \"./web\"",
                limit
            );
        }
    };

    if spa_dirs.is_empty() {
        bail!("Could not find package.json. Please create heisenberg.toml manually.");
    }

    let spa = if spa_dirs.len() == 1 {
        SpaConfigOrArray::Single(SpaConfig {
            name: None,
            working_dir: spa_dirs.into_iter().next().unwrap(),
            output_dir: None,
            dev_command: None,
            build_command: None,
            dev_server: None,
        })
    } else {
        SpaConfigOrArray::Multiple(
            spa_dirs
                .into_iter()
                .map(|working_dir| {
                    let name = working_dir
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(String::from);
                    SpaConfig {
                        name,
                        working_dir,
                        output_dir: None,
                        dev_command: None,
                        build_command: None,
                        dev_server: None,
                    }
                })
                .collect(),
        )
    };

    let (backend, backend_hint) = infer_backend_in_dir(base_dir);

    Ok((HeisenbergConfig { backend, spa }, backend_hint))
}

fn infer_backend_in_dir(base_dir: &Path) -> (Option<BackendConfig>, Option<String>) {
    match discover_backend(base_dir) {
        DiscoveryOutcome::Found(target) => {
            if let Some(package) = target.package {
                return (
                    Some(BackendConfig {
                        working_dir: None,
                        package: Some(package.clone()),
                        bin: None,
                    }),
                    Some(format!(
                        "Detected Cargo workspace backend package \"{package}\"."
                    )),
                );
            }
            if !same_relative_path(&target.working_dir, base_dir) {
                let rel = rebase_relative_path(base_dir, &target.working_dir);
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                let normalized = if rel.is_relative() && !rel_str.starts_with('.') {
                    format!("./{rel_str}")
                } else {
                    rel_str
                };
                return (
                    Some(BackendConfig {
                        working_dir: Some(PathBuf::from(&normalized)),
                        package: None,
                        bin: None,
                    }),
                    Some(format!("Detected Rust backend crate at {normalized}.")),
                );
            }
            // Standard root Cargo.toml [package]: omit [backend]
            (None, None)
        }
        DiscoveryOutcome::Ambiguous(candidates) => (
            None,
            Some(format!(
                "Multiple Rust backend candidates found ({}). Add a [backend] section to heisenberg.toml if needed.",
                candidates.join(", ")
            )),
        ),
        DiscoveryOutcome::NotFound | DiscoveryOutcome::LimitExceeded { .. } => (None, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use heisenberg_config::MAX_SUBDIR_SCAN;
    use tempfile::TempDir;

    #[test]
    fn test_infer_supports_root_package_json() {
        let temp = TempDir::new().unwrap();
        fs::write(temp.path().join("package.json"), "{}").unwrap();

        let (config, _) = infer_config_in_dir(temp.path()).unwrap();
        let spas = config.spas();
        assert_eq!(spas.len(), 1);
        assert_eq!(spas[0].working_dir, PathBuf::from("."));
        assert_eq!(spas[0].output_dir, None);
    }

    #[test]
    fn test_infer_omits_output_dir_and_supports_arbitrary_folder_name() {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("ui/dist")).unwrap();
        fs::write(temp.path().join("ui/package.json"), "{}").unwrap();

        let (config, _) = infer_config_in_dir(temp.path()).unwrap();
        let spas = config.spas();
        assert_eq!(spas.len(), 1);
        assert_eq!(spas[0].working_dir, PathBuf::from("./ui"));
        assert_eq!(spas[0].output_dir, None);
    }

    #[test]
    fn test_infer_generates_multi_spa_array() {
        let temp = TempDir::new().unwrap();
        for dir in ["app", "admin"] {
            fs::create_dir_all(temp.path().join(dir)).unwrap();
            fs::write(temp.path().join(dir).join("package.json"), "{}").unwrap();
        }

        let (config, _) = infer_config_in_dir(temp.path()).unwrap();
        let spas = config.spas();
        assert_eq!(spas.len(), 2);
        assert_eq!(spas[0].name.as_deref(), Some("admin"));
        assert_eq!(spas[1].name.as_deref(), Some("app"));
    }

    #[test]
    fn test_infer_writes_backend_for_split_repo_and_virtual_workspace() {
        // Split repo: api/ + ui/
        let split = TempDir::new().unwrap();
        fs::create_dir_all(split.path().join("ui")).unwrap();
        fs::write(split.path().join("ui/package.json"), "{}").unwrap();
        fs::create_dir_all(split.path().join("api")).unwrap();
        fs::write(
            split.path().join("api/Cargo.toml"),
            "[package]\nname = \"api\"\nversion = \"0.1.0\"\n[dependencies]\nheisenberg = \"0.7\"\n",
        )
        .unwrap();

        run_in_dir(split.path()).unwrap();
        let content = fs::read_to_string(split.path().join("heisenberg.toml")).unwrap();
        assert!(content.contains("[backend]"), "{content}");
        assert!(content.contains("working_dir = \"./api\""), "{content}");
        assert!(content.contains("working_dir = \"./ui\""), "{content}");
        assert!(!content.contains("output_dir"), "{content}");

        // Virtual Cargo workspace
        let ws = TempDir::new().unwrap();
        fs::create_dir_all(ws.path().join("web")).unwrap();
        fs::write(ws.path().join("web/package.json"), "{}").unwrap();
        fs::write(
            ws.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n",
        )
        .unwrap();
        fs::create_dir_all(ws.path().join("crates/server")).unwrap();
        fs::write(
            ws.path().join("crates/server/Cargo.toml"),
            "[package]\nname = \"my-server\"\nversion = \"0.1.0\"\n[dependencies]\nheisenberg = \"0.7\"\n",
        )
        .unwrap();

        run_in_dir(ws.path()).unwrap();
        let ws_content = fs::read_to_string(ws.path().join("heisenberg.toml")).unwrap();
        assert!(ws_content.contains("[backend]"), "{ws_content}");
        assert!(
            ws_content.contains("package = \"my-server\""),
            "{ws_content}"
        );
    }

    #[test]
    fn test_run_in_dir_creates_config_file_without_backend_for_root_package() {
        let temp = TempDir::new().unwrap();
        fs::write(
            temp.path().join("Cargo.toml"),
            "[package]\nname = \"root-app\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::create_dir_all(temp.path().join("web")).unwrap();
        fs::write(temp.path().join("web/package.json"), "{}").unwrap();

        run_in_dir(temp.path()).unwrap();

        let content = fs::read_to_string(temp.path().join("heisenberg.toml")).unwrap();
        assert!(content.contains("[spa]"), "{content}");
        assert!(!content.contains("[backend]"), "{content}");
        assert!(!content.contains("output_dir"), "{content}");
    }

    #[test]
    fn test_run_in_dir_fails_when_config_exists_or_cap_exceeded() {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("web")).unwrap();
        fs::write(temp.path().join("web/package.json"), "{}").unwrap();
        fs::write(temp.path().join("heisenberg.toml"), "existing").unwrap();

        let err = run_in_dir(temp.path()).unwrap_err();
        assert!(err.to_string().contains("already exists"));

        let huge = TempDir::new().unwrap();
        for i in 0..=MAX_SUBDIR_SCAN {
            fs::create_dir(huge.path().join(format!("d{i:03}"))).unwrap();
        }
        let err = run_in_dir(huge.path()).unwrap_err();
        assert!(err.to_string().contains("more than"), "{err}");
    }
}
