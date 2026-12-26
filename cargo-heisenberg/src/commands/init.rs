use anyhow::{Context, Result};
use heisenberg::config::{HeisenbergConfig, SpaConfig};
use std::fs;
use std::path::{Path, PathBuf};

use super::infer;

/// Run the init command in the current directory.
pub fn run() -> Result<()> {
    run_in_dir(Path::new("."))
}

/// Run the init command in the specified directory.
pub fn run_in_dir(base_dir: &Path) -> Result<()> {
    let config_path = base_dir.join("heisenberg.toml");

    if config_path.exists() {
        anyhow::bail!("heisenberg.toml already exists");
    }

    // Infer SPA configuration
    let spa_config = infer_spa_config_in_dir(base_dir)?;

    let config = HeisenbergConfig {
        spa: heisenberg::config::toml_config::SpaConfigOrArray::Single(spa_config),
    };

    let toml_content = toml::to_string_pretty(&config)?;
    fs::write(&config_path, toml_content).context("Failed to write heisenberg.toml")?;

    println!("✅ Created heisenberg.toml");
    Ok(())
}

/// Infer SPA configuration from the specified base directory.
///
/// Checks common frontend directory patterns and returns the first match.
pub fn infer_spa_config_in_dir(base_dir: &Path) -> Result<SpaConfig> {
    for dir in ["web", "frontend", "."] {
        let abs_working_dir = base_dir.join(dir);
        if !abs_working_dir.join("package.json").exists() {
            continue;
        }

        // Config paths are relative to base_dir
        let output_dir = infer::find_output_dir(&abs_working_dir);
        let output_subdir = output_dir
            .strip_prefix(&abs_working_dir)
            .unwrap_or(&output_dir);
        let working_dir = if dir == "." {
            PathBuf::from(".")
        } else {
            PathBuf::from(format!("./{}", dir))
        };

        return Ok(SpaConfig {
            name: None,
            output_dir: working_dir.join(output_subdir),
            working_dir,
            dev_command: None,
            build_command: None,
            dev_server: None,
        });
    }

    anyhow::bail!("Could not find package.json. Please create heisenberg.toml manually.");
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    // Note: init supports root-level package.json unlike build/run
    #[test]
    fn test_infer_supports_root_package_json() {
        let temp = TempDir::new().unwrap();
        fs::write(temp.path().join("package.json"), "{}").unwrap();

        let config = infer_spa_config_in_dir(temp.path()).unwrap();
        assert_eq!(config.working_dir, PathBuf::from("."));
    }

    #[test]
    fn test_infer_uses_existing_output_dir() {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("web/dist")).unwrap();
        fs::write(temp.path().join("web/package.json"), "{}").unwrap();

        let config = infer_spa_config_in_dir(temp.path()).unwrap();
        assert_eq!(config.output_dir, PathBuf::from("./web/dist"));

        fs::create_dir(temp.path().join("web/build")).unwrap();
        let config = infer_spa_config_in_dir(temp.path()).unwrap();
        assert_eq!(config.output_dir, PathBuf::from("./web/build"));
    }

    #[test]
    fn test_run_in_dir_creates_config_file() {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("web")).unwrap();
        fs::write(temp.path().join("web/package.json"), "{}").unwrap();

        run_in_dir(temp.path()).unwrap();

        let content = fs::read_to_string(temp.path().join("heisenberg.toml")).unwrap();
        assert!(content.contains("[spa]"));
    }

    #[test]
    fn test_run_in_dir_fails_when_config_exists() {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("web")).unwrap();
        fs::write(temp.path().join("web/package.json"), "{}").unwrap();
        fs::write(temp.path().join("heisenberg.toml"), "existing").unwrap();

        let err = run_in_dir(temp.path()).unwrap_err();
        assert!(err.to_string().contains("already exists"));
    }
}
