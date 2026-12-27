//! Shared SPA configuration inference logic.

use anyhow::{anyhow, bail, Result};
use heisenberg::config::{HeisenbergConfig, SpaConfig};
use std::path::{Path, PathBuf};

/// Find the frontend working directory (web or frontend).
pub fn find_frontend_dir(base_dir: &Path) -> Result<PathBuf> {
    if base_dir.join("web/package.json").exists() {
        Ok(PathBuf::from("./web"))
    } else if base_dir.join("frontend/package.json").exists() {
        Ok(PathBuf::from("./frontend"))
    } else {
        bail!(
            "No frontend found. Create heisenberg.toml or add ./web/package.json or ./frontend/package.json"
        )
    }
}

/// Load the SPAs from heisenberg.toml, or `None` if the file doesn't exist.
///
/// A file that can't be parsed is an error, so mistakes aren't silently ignored.
pub fn load_config(base_dir: &Path) -> Result<Option<Vec<SpaConfig>>> {
    let config_path = base_dir.join("heisenberg.toml");
    if !config_path.exists() {
        return Ok(None);
    }

    let config = HeisenbergConfig::from_file(&config_path).map_err(|e| anyhow!(e))?;
    let spas: Vec<SpaConfig> = config.spas().into_iter().cloned().collect();
    if spas.is_empty() {
        bail!("No SPA configurations found in heisenberg.toml");
    }
    Ok(Some(spas))
}

/// Find the output directory based on common framework patterns.
pub fn find_output_dir(working_dir: &Path) -> PathBuf {
    heisenberg::utils::infer_output_dir(working_dir)
}

/// Infer build command from package.json scripts.
pub fn infer_build_command(working_dir: &Path) -> Option<String> {
    let content = std::fs::read_to_string(working_dir.join("package.json")).ok()?;
    let json: serde_json::Value = serde_json::from_str(&content).ok()?;
    let pm = heisenberg::utils::PackageManager::detect(working_dir, None);

    json.get("scripts")
        .and_then(|s| s.as_object())
        .and_then(|scripts| {
            ["build", "build:release", "build:dist"]
                .iter()
                .find(|name| scripts.contains_key(**name))
                .map(|name| pm.run_script_command(name))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn test_find_frontend_dir_web() {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("web")).unwrap();
        fs::write(temp.path().join("web/package.json"), "{}").unwrap();

        assert_eq!(
            find_frontend_dir(temp.path()).unwrap(),
            PathBuf::from("./web")
        );
    }

    #[test]
    fn test_find_frontend_dir_frontend() {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("frontend")).unwrap();
        fs::write(temp.path().join("frontend/package.json"), "{}").unwrap();

        assert_eq!(
            find_frontend_dir(temp.path()).unwrap(),
            PathBuf::from("./frontend")
        );
    }

    #[test]
    fn test_find_frontend_dir_prefers_web() {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("web")).unwrap();
        fs::create_dir_all(temp.path().join("frontend")).unwrap();
        fs::write(temp.path().join("web/package.json"), "{}").unwrap();
        fs::write(temp.path().join("frontend/package.json"), "{}").unwrap();

        assert_eq!(
            find_frontend_dir(temp.path()).unwrap(),
            PathBuf::from("./web")
        );
    }

    #[test]
    fn test_find_frontend_dir_not_found() {
        let temp = TempDir::new().unwrap();
        assert!(find_frontend_dir(temp.path()).is_err());
    }

    #[test]
    fn test_find_output_dir_existing() {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("dist")).unwrap();

        assert_eq!(find_output_dir(temp.path()), temp.path().join("dist"));
    }

    #[test]
    fn test_find_output_dir_default() {
        let temp = TempDir::new().unwrap();
        assert_eq!(find_output_dir(temp.path()), temp.path().join("dist"));
    }

    #[test]
    fn test_load_config() {
        let temp = TempDir::new().unwrap();
        assert!(load_config(temp.path()).unwrap().is_none());

        let path = temp.path().join("heisenberg.toml");
        fs::write(&path, "[spa]\nworking_dir = \"a\"\noutput_dir = \"b\"").unwrap();
        assert_eq!(load_config(temp.path()).unwrap().unwrap().len(), 1);

        // Neither broken syntax nor missing fields may fall back to inference
        for broken in ["[spa", "[spa]\nworking_dir = \"a\"", ""] {
            fs::write(&path, broken).unwrap();
            assert!(load_config(temp.path()).is_err(), "accepted {broken:?}");
        }
    }

    #[test]
    fn test_infer_build_command_found() {
        let temp = TempDir::new().unwrap();
        fs::write(
            temp.path().join("package.json"),
            r#"{"scripts":{"build":"vite build"}}"#,
        )
        .unwrap();

        assert_eq!(
            infer_build_command(temp.path()),
            Some("npm run build".to_string())
        );
    }

    #[test]
    fn test_infer_build_command_not_found() {
        let temp = TempDir::new().unwrap();
        fs::write(
            temp.path().join("package.json"),
            r#"{"scripts":{"dev":"vite"}}"#,
        )
        .unwrap();

        assert_eq!(infer_build_command(temp.path()), None);
    }

    #[test]
    fn test_infer_build_command_detects_package_manager() {
        for (lockfile, expected) in [
            ("pnpm-lock.yaml", "pnpm run build"),
            ("yarn.lock", "yarn run build"),
            ("bun.lock", "bun run build"),
        ] {
            let temp = TempDir::new().unwrap();
            fs::write(
                temp.path().join("package.json"),
                r#"{"scripts":{"build":"vite build"}}"#,
            )
            .unwrap();
            fs::write(temp.path().join(lockfile), "").unwrap();

            assert_eq!(
                infer_build_command(temp.path()),
                Some(expected.to_string()),
                "lockfile {lockfile}"
            );
        }
    }
}
