use anyhow::{Context, Result};
use heisenberg::config::SpaConfig;
use heisenberg::utils::{shell_command, PackageManager};
use std::path::Path;
use std::process::Command;

use super::infer;

/// Run the build command in the current directory.
pub fn run(cargo_args: Vec<String>) -> Result<()> {
    run_in_dir(Path::new("."), cargo_args)
}

/// Run the build command in the specified directory.
pub fn run_in_dir(base_dir: &Path, cargo_args: Vec<String>) -> Result<()> {
    let project = infer::resolve_project(base_dir, &cargo_args)?;

    // Build all SPAs
    for (idx, spa) in project.spas.iter().enumerate() {
        if project.spas.len() > 1 {
            println!("📦 Building SPA {} at {:?}", idx + 1, spa.working_dir);
        }
        build_spa(spa, &project.config_dir)?;
    }

    // Run cargo build
    println!("🦀 Running cargo build...");
    let mut cmd = Command::new("cargo");
    cmd.arg("build");
    infer::apply_backend_args(&mut cmd, &project.backend, &cargo_args);
    let status = cmd.status().context("Failed to run cargo build")?;

    if !status.success() {
        anyhow::bail!("cargo build failed");
    }

    println!("✅ Build complete");
    Ok(())
}

/// Determine the optional install command and build command for a SPA.
fn resolve_build_plan(spa: &SpaConfig, working_dir: &Path) -> Result<(Option<String>, String)> {
    let build_cmd = spa
        .build_command
        .clone()
        .or_else(|| infer::infer_build_command(working_dir))
        .unwrap_or_else(|| PackageManager::detect(working_dir, None).run_script_command("build"));

    if build_cmd.trim().is_empty() {
        anyhow::bail!("Build command cannot be empty");
    }

    let pm = PackageManager::detect(working_dir, Some(&build_cmd));
    let install_cmd = if !working_dir.join("node_modules").exists()
        && working_dir.join("package.json").exists()
    {
        Some(pm.install_command())
    } else {
        None
    };

    Ok((install_cmd, build_cmd))
}

/// Build a single SPA by installing dependencies and running the build command.
fn build_spa(spa: &SpaConfig, base_dir: &Path) -> Result<()> {
    let working_dir = base_dir.join(&spa.working_dir);
    let (install_cmd, build_cmd) = resolve_build_plan(spa, &working_dir)?;

    if let Some(install_cmd) = install_cmd {
        println!("📦 Installing dependencies ({})...", install_cmd);
        let install_status = shell_command(&install_cmd)
            .current_dir(&working_dir)
            .status()
            .with_context(|| format!("Failed to run {}", install_cmd))?;

        if !install_status.success() {
            anyhow::bail!("{} failed", install_cmd);
        }
    }

    println!("🏗️  Building frontend: {}", build_cmd);

    let status = shell_command(&build_cmd)
        .current_dir(&working_dir)
        .status()
        .context("Failed to run build command")?;

    if !status.success() {
        anyhow::bail!("Frontend build failed");
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::TempDir;

    #[test]
    fn test_build_spa_runs_build_command() {
        let temp = TempDir::new().unwrap();
        let web = temp.path().join("web");
        fs::create_dir_all(&web).unwrap();
        fs::create_dir_all(web.join("node_modules")).unwrap(); // skip npm install
        fs::write(web.join("package.json"), "{}").unwrap();

        let config = SpaConfig {
            name: None,
            working_dir: PathBuf::from("./web"),
            output_dir: Some(PathBuf::from("./web/build")),
            dev_command: None,
            build_command: Some("echo done".to_string()),
            dev_server: None,
        };

        let result = build_spa(&config, temp.path());
        assert!(result.is_ok());
    }

    #[test]
    fn test_build_spa_fails_on_bad_command() {
        let temp = TempDir::new().unwrap();
        let web = temp.path().join("web");
        fs::create_dir_all(&web).unwrap();
        fs::create_dir_all(web.join("node_modules")).unwrap();
        fs::write(web.join("package.json"), "{}").unwrap();

        let config = SpaConfig {
            name: None,
            working_dir: PathBuf::from("./web"),
            output_dir: Some(PathBuf::from("./web/build")),
            dev_command: None,
            build_command: Some("false".to_string()), // exits with code 1
            dev_server: None,
        };

        let result = build_spa(&config, temp.path());
        assert!(result.is_err());
    }

    #[test]
    fn test_build_spa_runs_npm_install_when_no_node_modules() {
        let temp = TempDir::new().unwrap();
        let web = temp.path().join("web");
        fs::create_dir_all(&web).unwrap();
        // No node_modules - should trigger npm install
        // Empty deps so install is fast
        fs::write(
            web.join("package.json"),
            r#"{"scripts":{"build":"echo built"}}"#,
        )
        .unwrap();

        let config = SpaConfig {
            name: None,
            working_dir: PathBuf::from("./web"),
            output_dir: Some(PathBuf::from("./web/build")),
            dev_command: None,
            build_command: Some("echo done".to_string()),
            dev_server: None,
        };

        let result = build_spa(&config, temp.path());
        assert!(result.is_ok());
    }

    #[test]
    fn test_build_spa_uses_default_command() {
        let temp = TempDir::new().unwrap();
        let web = temp.path().join("web");
        fs::create_dir_all(&web).unwrap();
        fs::create_dir_all(web.join("node_modules")).unwrap();
        // package.json with a build script that just echoes
        fs::write(
            web.join("package.json"),
            r#"{"scripts":{"build":"echo built"}}"#,
        )
        .unwrap();

        let config = SpaConfig {
            name: None,
            working_dir: PathBuf::from("./web"),
            output_dir: None,
            dev_command: None,
            build_command: None, // should default to "npm run build"
            dev_server: None,
        };

        let result = build_spa(&config, temp.path());
        assert!(result.is_ok());
    }

    #[test]
    fn test_build_spa_supports_shell_syntax_and_quotes() {
        let temp = TempDir::new().unwrap();
        let web = temp.path().join("web");
        fs::create_dir_all(web.join("node_modules")).unwrap();
        fs::write(web.join("package.json"), "{}").unwrap();

        let config = SpaConfig {
            name: None,
            working_dir: PathBuf::from("./web"),
            output_dir: None,
            dev_command: None,
            build_command: Some(r#"echo "step 1" > marker.txt && echo done"#.to_string()),
            dev_server: None,
        };

        assert!(build_spa(&config, temp.path()).is_ok());
        assert!(web.join("marker.txt").exists());
    }

    #[test]
    fn test_build_spa_rejects_empty_command() {
        let temp = TempDir::new().unwrap();
        let web = temp.path().join("web");
        fs::create_dir_all(web.join("node_modules")).unwrap();
        fs::write(web.join("package.json"), "{}").unwrap();

        let config = SpaConfig {
            name: None,
            working_dir: PathBuf::from("./web"),
            output_dir: None,
            dev_command: None,
            build_command: Some("   ".to_string()),
            dev_server: None,
        };

        assert!(build_spa(&config, temp.path()).is_err());
    }

    #[test]
    fn test_resolve_build_plan_detects_package_manager_and_skips_missing_pkg_json() {
        let temp = TempDir::new().unwrap();
        let web = temp.path().join("web");
        fs::create_dir_all(&web).unwrap();

        // Without package.json, no install is scheduled
        let spa = SpaConfig {
            name: None,
            working_dir: PathBuf::from("./web"),
            output_dir: None,
            dev_command: None,
            build_command: Some("echo ok".to_string()),
            dev_server: None,
        };
        let (install, build) = resolve_build_plan(&spa, &web).unwrap();
        assert_eq!(install, None);
        assert_eq!(build, "echo ok");

        // With pnpm-lock.yaml and package.json, both install and inferred build use pnpm
        fs::write(
            web.join("package.json"),
            r#"{"scripts":{"build":"vite build"}}"#,
        )
        .unwrap();
        fs::write(web.join("pnpm-lock.yaml"), "").unwrap();
        let inferred_spa = SpaConfig {
            build_command: None,
            ..spa.clone()
        };
        let (install, build) = resolve_build_plan(&inferred_spa, &web).unwrap();
        assert_eq!(install.as_deref(), Some("pnpm install"));
        assert_eq!(build, "pnpm run build");

        // Explicit build_command overrides lockfile for install command too
        let explicit_bun = SpaConfig {
            build_command: Some("bun run build".to_string()),
            ..spa
        };
        let (install, build) = resolve_build_plan(&explicit_bun, &web).unwrap();
        assert_eq!(install.as_deref(), Some("bun install"));
        assert_eq!(build, "bun run build");
    }

    #[test]
    fn test_run_in_dir_split_repo_zero_config_and_from_subdir() {
        let temp = TempDir::new().unwrap();
        fs::create_dir(temp.path().join(".git")).unwrap();

        // Frontend in ./ui with a fast no-op build script
        let ui = temp.path().join("ui");
        fs::create_dir_all(ui.join("node_modules")).unwrap();
        fs::write(
            ui.join("package.json"),
            r#"{"scripts":{"build":"echo built-ui"}}"#,
        )
        .unwrap();

        // Rust backend in ./api (no Cargo.toml at repo root!)
        let api = temp.path().join("api");
        fs::create_dir_all(api.join("src")).unwrap();
        fs::write(
            api.join("Cargo.toml"),
            "[package]\nname = \"split-api\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(api.join("src/main.rs"), "fn main() {}\n").unwrap();

        // Works from repo root without heisenberg.toml or root Cargo.toml
        run_in_dir(temp.path(), vec![]).unwrap();
        // Also works when invoked from inside api/
        run_in_dir(&api, vec![]).unwrap();
    }

    #[test]
    #[ignore] // Requires npm/node and clean SvelteKit state - run manually
    fn test_run_in_dir_with_example() {
        let example_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("examples/axum-sveltekit");

        let result = run_in_dir(&example_dir, vec!["--release".to_string()]);
        assert!(result.is_ok());
    }
}
