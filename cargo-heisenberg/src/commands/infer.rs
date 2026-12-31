//! Shared SPA and backend project resolution logic.

use anyhow::{anyhow, bail, Result};
use heisenberg::config::{BackendConfig, HeisenbergConfig, SpaConfig};
use heisenberg_config::{
    discover_backend, discover_spa_dir, find_config_file, find_repo_root, BackendTarget,
    DiscoveryOutcome, MAX_SUBDIR_SCAN, MAX_WORKSPACE_MEMBERS,
};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Resolved Heisenberg project context for CLI commands (`build` and `run`).
#[derive(Debug, Clone)]
pub struct ProjectContext {
    /// Directory containing `heisenberg.toml`, or the inferred project root.
    pub config_dir: PathBuf,
    /// Configured or inferred SPAs (relative paths are anchored at `config_dir`).
    pub spas: Vec<SpaConfig>,
    /// Resolved Rust backend invocation target.
    pub backend: BackendTarget,
}

/// Resolve the full Heisenberg project (config root, SPAs, and Rust backend) from `base_dir`.
///
/// Behavior:
/// - If `heisenberg.toml` exists in `base_dir` or an ancestor directory (up to `.git`, max 16
///   levels), loads it with **zero directory scans** for SPAs.
/// - Otherwise performs bounded depth-1 zero-config discovery in `base_dir` (and in the git
///   repository root when invoked from a subdirectory such as `api/`).
/// - Resolves the Rust backend from `--manifest-path` (passthrough), `[backend]` in
///   `heisenberg.toml`, root `Cargo.toml`, virtual Cargo workspace member depending on
///   `heisenberg`, or bounded depth-1 subdirectory crate scan.
pub fn resolve_project(base_dir: &Path, cargo_args: &[String]) -> Result<ProjectContext> {
    let (config_dir, config, spas) = resolve_spas_and_config(base_dir)?;

    let backend = if has_cargo_flag(cargo_args, &["--manifest-path"]) {
        // Respect explicit `--manifest-path` untouched relative to the caller's directory
        BackendTarget {
            working_dir: base_dir.to_path_buf(),
            package: None,
            bin: None,
        }
    } else if let Some(backend_cfg) = config.as_ref().and_then(|c| c.backend.as_ref()) {
        resolve_explicit_backend(&config_dir, backend_cfg)?
    } else {
        resolve_discovered_backend(&config_dir)?
    };

    Ok(ProjectContext {
        config_dir,
        spas,
        backend,
    })
}

/// Apply resolved backend working directory and `-p` / `--bin` flags to a `cargo` command,
/// respecting any `-p` / `--package` / `--bin` flags already passed by the user before `--`.
pub fn apply_backend_args(cmd: &mut Command, backend: &BackendTarget, cargo_args: &[String]) {
    cmd.current_dir(&backend.working_dir);

    if let Some(pkg) = &backend.package {
        if !has_cargo_flag(cargo_args, &["-p", "--package"]) {
            cmd.arg("-p").arg(pkg);
        }
    }

    if let Some(bin) = &backend.bin {
        if !has_cargo_flag(cargo_args, &["--bin"]) {
            cmd.arg("--bin").arg(bin);
        }
    }

    cmd.args(cargo_args);
}

/// Returns `true` if any of `flags` appears in `cargo_args` before a `--` separator.
pub fn has_cargo_flag(cargo_args: &[String], flags: &[&str]) -> bool {
    for arg in cargo_args {
        if arg == "--" {
            break;
        }
        for flag in flags {
            if arg == flag
                || arg
                    .strip_prefix(flag)
                    .is_some_and(|rest| rest.starts_with('='))
            {
                return true;
            }
            // Handle short attached form such as `-pmy-crate`
            if flag.len() == 2
                && flag.starts_with('-')
                && !flag.starts_with("--")
                && arg.starts_with(flag)
                && arg.len() > 2
            {
                return true;
            }
        }
    }
    false
}

fn resolve_spas_and_config(
    base_dir: &Path,
) -> Result<(PathBuf, Option<HeisenbergConfig>, Vec<SpaConfig>)> {
    // Fast path: check base_dir directly first so relative base_dir (like ".") stays clean
    let local_config = base_dir.join("heisenberg.toml");
    let config_path = if local_config.is_file() {
        Some(local_config)
    } else {
        find_config_file(base_dir)
    };

    if let Some(path) = config_path {
        let config_dir = path.parent().unwrap_or(base_dir).to_path_buf();
        let config = HeisenbergConfig::from_file(&path).map_err(|e| anyhow!(e))?;
        let spas: Vec<SpaConfig> = config.spas().into_iter().cloned().collect();
        if spas.is_empty() {
            bail!(
                "No SPA configurations found in {}\n\nAdd a [spa] section, for example:\n\n[spa]\nworking_dir = \"./web\"",
                path.display()
            );
        }
        return Ok((config_dir, Some(config), spas));
    }

    // Zero-config SPA discovery in base_dir first
    match discover_spa_dir(base_dir) {
        DiscoveryOutcome::Found(working_dir) => {
            return Ok((
                base_dir.to_path_buf(),
                None,
                vec![inferred_spa(working_dir)],
            ));
        }
        DiscoveryOutcome::Ambiguous(dirs) => bail!(format_ambiguous_spas(&dirs)),
        DiscoveryOutcome::LimitExceeded { limit } => bail!(format_spa_limit_exceeded(limit)),
        DiscoveryOutcome::NotFound => {}
    }

    // Subdirectory-tolerant fallback: if we are inside a git repo, check the repo root
    if let Some(repo_root) = find_repo_root(base_dir) {
        let same_as_base = base_dir
            .canonicalize()
            .ok()
            .zip(repo_root.canonicalize().ok())
            .is_some_and(|(a, b)| a == b);

        if !same_as_base {
            match discover_spa_dir(&repo_root) {
                DiscoveryOutcome::Found(working_dir) => {
                    return Ok((repo_root, None, vec![inferred_spa(working_dir)]));
                }
                DiscoveryOutcome::Ambiguous(dirs) => bail!(format_ambiguous_spas(&dirs)),
                DiscoveryOutcome::LimitExceeded { limit } => {
                    bail!(format_spa_limit_exceeded(limit))
                }
                DiscoveryOutcome::NotFound => {}
            }
        }
    }

    bail!(
        "No frontend found.\n\nCreate a heisenberg.toml (or run `cargo heisenberg init`), for example:\n\n[spa]\nworking_dir = \"./web\""
    )
}

fn inferred_spa(working_dir: PathBuf) -> SpaConfig {
    SpaConfig {
        name: None,
        working_dir,
        output_dir: None,
        dev_command: None,
        build_command: None,
        dev_server: None,
    }
}

fn resolve_explicit_backend(config_dir: &Path, cfg: &BackendConfig) -> Result<BackendTarget> {
    let working_dir = match &cfg.working_dir {
        Some(dir) if dir.is_absolute() => dir.clone(),
        Some(dir) => config_dir.join(dir),
        None => config_dir.to_path_buf(),
    };

    if !working_dir.is_dir() {
        bail!(
            "Configured [backend].working_dir does not exist: {}\n\nCheck [backend] in {}/heisenberg.toml.",
            working_dir.display(),
            config_dir.display()
        );
    }

    Ok(BackendTarget {
        working_dir,
        package: cfg.package.clone(),
        bin: cfg.bin.clone(),
    })
}

fn resolve_discovered_backend(config_dir: &Path) -> Result<BackendTarget> {
    let has_root_manifest = config_dir.join("Cargo.toml").is_file();
    match discover_backend(config_dir) {
        DiscoveryOutcome::Found(target) => Ok(target),
        DiscoveryOutcome::Ambiguous(candidates) => {
            if has_root_manifest {
                let first = candidates
                    .first()
                    .map(String::as_str)
                    .unwrap_or("my-backend");
                bail!(
                    "Found multiple Cargo workspace packages depending on `heisenberg`: {}.\n\nSpecify which backend to run in heisenberg.toml:\n\n[backend]\npackage = \"{}\"",
                    candidates.join(", "),
                    first
                )
            } else {
                let first = candidates.first().map(String::as_str).unwrap_or("./api");
                bail!(
                    "Found multiple Rust crates: {}.\n\nSpecify which backend to run in heisenberg.toml:\n\n[backend]\nworking_dir = \"{}\"",
                    candidates.join(", "),
                    first
                )
            }
        }
        DiscoveryOutcome::LimitExceeded { limit } => {
            if has_root_manifest {
                bail!(
                    "This Cargo workspace has more than {} members (or uses nested globs), so zero-config backend discovery stopped to stay fast.\n\nAdd [backend] to heisenberg.toml:\n\n[backend]\npackage = \"my-server\"",
                    limit.max(MAX_WORKSPACE_MEMBERS)
                )
            } else {
                bail!(
                    "This directory has more than {} subdirectories, so zero-config backend discovery stopped to stay fast.\n\nAdd [backend] to heisenberg.toml:\n\n[backend]\nworking_dir = \"./api\"",
                    limit.max(MAX_SUBDIR_SCAN)
                )
            }
        }
        DiscoveryOutcome::NotFound => {
            if has_root_manifest {
                bail!(
                    "Found a virtual Cargo workspace at {}, but no workspace member lists `heisenberg` in its dependencies.\n\nEither add `heisenberg` to your backend crate or specify it in heisenberg.toml:\n\n[backend]\npackage = \"my-server\"",
                    config_dir.display()
                )
            } else {
                bail!(
                    "No Rust backend found (no Cargo.toml in {} or its immediate subdirectories).\n\nIf your backend lives in a nested directory, add [backend] to heisenberg.toml:\n\n[backend]\nworking_dir = \"./path/to/backend\"",
                    config_dir.display()
                )
            }
        }
    }
}

fn format_ambiguous_spas(dirs: &[String]) -> String {
    let snippets: Vec<String> = dirs
        .iter()
        .map(|dir| {
            let name = dir.trim_start_matches("./");
            format!("[[spa]]\nname = \"{name}\"\nworking_dir = \"{dir}\"")
        })
        .collect();
    format!(
        "Found multiple frontend directories: {}.\n\nAdd them to heisenberg.toml (or run `cargo heisenberg init`):\n\n{}",
        dirs.join(", "),
        snippets.join("\n\n")
    )
}

fn format_spa_limit_exceeded(limit: usize) -> String {
    format!(
        "This directory has more than {} subdirectories, so zero-config frontend discovery stopped to stay fast.\n\nCreate a heisenberg.toml to point directly at your frontend:\n\n[spa]\nworking_dir = \"./web\"",
        limit
    )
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
    fn test_resolve_project_frontend_conventions_and_ambiguity() {
        let temp = TempDir::new().unwrap();
        fs::write(
            temp.path().join("Cargo.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        // Arbitrary name works when unambiguous
        fs::create_dir_all(temp.path().join("ui")).unwrap();
        fs::write(temp.path().join("ui/package.json"), "{}").unwrap();
        let ctx = resolve_project(temp.path(), &[]).unwrap();
        assert_eq!(ctx.spas[0].working_dir, PathBuf::from("./ui"));

        // Multiple arbitrary dirs produce copy-pasteable [[spa]] error
        fs::create_dir_all(temp.path().join("admin")).unwrap();
        fs::write(temp.path().join("admin/package.json"), "{}").unwrap();
        let err = resolve_project(temp.path(), &[]).unwrap_err().to_string();
        assert!(err.contains("[[spa]]"), "{err}");
        assert!(err.contains("./admin"), "{err}");
        assert!(err.contains("./ui"), "{err}");

        // ./frontend and ./web preserve 0.7 fast-path priority
        fs::create_dir_all(temp.path().join("frontend")).unwrap();
        fs::write(temp.path().join("frontend/package.json"), "{}").unwrap();
        assert_eq!(
            resolve_project(temp.path(), &[]).unwrap().spas[0].working_dir,
            PathBuf::from("./frontend")
        );

        fs::create_dir_all(temp.path().join("web")).unwrap();
        fs::write(temp.path().join("web/package.json"), "{}").unwrap();
        assert_eq!(
            resolve_project(temp.path(), &[]).unwrap().spas[0].working_dir,
            PathBuf::from("./web")
        );
    }

    #[test]
    fn test_resolve_project_config_validation() {
        let temp = TempDir::new().unwrap();
        fs::write(
            temp.path().join("Cargo.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let path = temp.path().join("heisenberg.toml");

        fs::write(&path, "[spa]\nworking_dir = \"a\"\noutput_dir = \"b\"").unwrap();
        assert_eq!(resolve_project(temp.path(), &[]).unwrap().spas.len(), 1);

        // output_dir is now optional
        fs::write(&path, "[spa]\nworking_dir = \"a\"").unwrap();
        assert_eq!(resolve_project(temp.path(), &[]).unwrap().spas.len(), 1);

        // Broken syntax, missing working_dir, or empty config must fail rather than fall back
        for broken in ["[spa", "[spa]\noutput_dir = \"b\"", ""] {
            fs::write(&path, broken).unwrap();
            assert!(
                resolve_project(temp.path(), &[]).is_err(),
                "accepted {broken:?}"
            );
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

    #[test]
    fn test_resolve_project_split_repo_and_from_subdirectory() {
        let temp = TempDir::new().unwrap();
        fs::create_dir(temp.path().join(".git")).unwrap();
        let api = temp.path().join("api");
        let ui = temp.path().join("ui");
        fs::create_dir_all(&api).unwrap();
        fs::create_dir_all(&ui).unwrap();
        fs::write(
            api.join("Cargo.toml"),
            "[package]\nname = \"api\"\nversion = \"0.1.0\"\n[dependencies]\nheisenberg = \"0.7\"\n",
        )
        .unwrap();
        fs::write(ui.join("package.json"), "{}").unwrap();

        // From repo root
        let ctx = resolve_project(temp.path(), &[]).unwrap();
        assert_eq!(ctx.config_dir, temp.path());
        assert_eq!(ctx.spas.len(), 1);
        assert_eq!(ctx.spas[0].working_dir, PathBuf::from("./ui"));
        assert_eq!(ctx.backend.working_dir, api);
        assert_eq!(ctx.backend.package, None);

        // From api/ subdirectory (zero-config, no heisenberg.toml)
        let sub_ctx = resolve_project(&api, &[]).unwrap();
        assert_eq!(sub_ctx.config_dir, temp.path());
        assert_eq!(sub_ctx.spas[0].working_dir, PathBuf::from("./ui"));
        assert_eq!(sub_ctx.backend.working_dir, api);
    }

    #[test]
    fn test_resolve_project_virtual_workspace_and_manifest_path_override() {
        let temp = TempDir::new().unwrap();
        fs::write(
            temp.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n",
        )
        .unwrap();
        let srv = temp.path().join("crates/srv");
        fs::create_dir_all(&srv).unwrap();
        fs::write(
            srv.join("Cargo.toml"),
            "[package]\nname = \"my-srv\"\nversion = \"0.1.0\"\n[dependencies]\nheisenberg = \"0.7\"\n",
        )
        .unwrap();
        fs::create_dir_all(temp.path().join("web")).unwrap();
        fs::write(temp.path().join("web/package.json"), "{}").unwrap();

        let ctx = resolve_project(temp.path(), &[]).unwrap();
        assert_eq!(ctx.backend.working_dir, temp.path());
        assert_eq!(ctx.backend.package.as_deref(), Some("my-srv"));

        // Explicit --manifest-path passes through untouched
        let override_args = vec![
            "--manifest-path".to_string(),
            "crates/srv/Cargo.toml".to_string(),
        ];
        let ctx_override = resolve_project(temp.path(), &override_args).unwrap();
        assert_eq!(ctx_override.backend.working_dir, temp.path());
        assert_eq!(ctx_override.backend.package, None);
    }

    #[test]
    fn test_resolve_project_explicit_backend_and_ancestor_toml() {
        let temp = TempDir::new().unwrap();
        fs::create_dir(temp.path().join(".git")).unwrap();
        let backend = temp.path().join("services/api");
        let ui = temp.path().join("apps/ui");
        fs::create_dir_all(&backend).unwrap();
        fs::create_dir_all(&ui).unwrap();
        fs::write(
            temp.path().join("heisenberg.toml"),
            r#"
[backend]
working_dir = "./services/api"
package = "api-server"
bin = "api-bin"

[spa]
working_dir = "./apps/ui"
"#,
        )
        .unwrap();

        let ctx = resolve_project(&backend, &[]).unwrap();
        assert_eq!(ctx.config_dir, temp.path());
        assert_eq!(ctx.backend.working_dir, temp.path().join("./services/api"));
        assert_eq!(ctx.backend.package.as_deref(), Some("api-server"));
        assert_eq!(ctx.backend.bin.as_deref(), Some("api-bin"));

        // Nonexistent explicit working_dir fails cleanly
        fs::write(
            temp.path().join("heisenberg.toml"),
            "[backend]\nworking_dir = \"./missing\"\n\n[spa]\nworking_dir = \"./apps/ui\"\n",
        )
        .unwrap();
        let err = resolve_project(temp.path(), &[]).unwrap_err().to_string();
        assert!(err.contains("does not exist"), "{err}");
    }

    #[test]
    fn test_resolve_project_error_messages_are_actionable() {
        // 1. Ambiguous split-repo backends -> suggests [backend] working_dir
        let split = TempDir::new().unwrap();
        fs::create_dir_all(split.path().join("web")).unwrap();
        fs::write(split.path().join("web/package.json"), "{}").unwrap();
        for name in ["api", "admin-api"] {
            fs::create_dir_all(split.path().join(name)).unwrap();
            fs::write(
                split.path().join(name).join("Cargo.toml"),
                format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n[dependencies]\nheisenberg = \"0.7\"\n"),
            )
            .unwrap();
        }
        let err = resolve_project(split.path(), &[]).unwrap_err().to_string();
        assert!(err.contains("working_dir ="), "{err}");

        // 2. Ambiguous virtual workspace backends -> suggests [backend] package
        let ws = TempDir::new().unwrap();
        fs::create_dir_all(ws.path().join("web")).unwrap();
        fs::write(ws.path().join("web/package.json"), "{}").unwrap();
        fs::write(
            ws.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"a\", \"b\"]\n",
        )
        .unwrap();
        for name in ["a", "b"] {
            fs::create_dir_all(ws.path().join(name)).unwrap();
            fs::write(
                ws.path().join(name).join("Cargo.toml"),
                format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n[dependencies]\nheisenberg = \"0.7\"\n"),
            )
            .unwrap();
        }
        let err = resolve_project(ws.path(), &[]).unwrap_err().to_string();
        assert!(err.contains("package ="), "{err}");

        // 3. Virtual workspace with no heisenberg member -> suggests [backend] package
        let ws_none = TempDir::new().unwrap();
        fs::create_dir_all(ws_none.path().join("web")).unwrap();
        fs::write(ws_none.path().join("web/package.json"), "{}").unwrap();
        fs::write(
            ws_none.path().join("Cargo.toml"),
            "[workspace]\nmembers = []\n",
        )
        .unwrap();
        let err = resolve_project(ws_none.path(), &[])
            .unwrap_err()
            .to_string();
        assert!(err.contains("virtual Cargo workspace"), "{err}");

        // 4. No Cargo.toml anywhere -> suggests [backend] working_dir
        let no_rs = TempDir::new().unwrap();
        fs::create_dir_all(no_rs.path().join("web")).unwrap();
        fs::write(no_rs.path().join("web/package.json"), "{}").unwrap();
        let err = resolve_project(no_rs.path(), &[]).unwrap_err().to_string();
        assert!(err.contains("No Rust backend found"), "{err}");

        // 5. Monorepo subdir limit exceeded -> suggests heisenberg.toml
        let huge = TempDir::new().unwrap();
        for i in 0..=MAX_SUBDIR_SCAN {
            fs::create_dir(huge.path().join(format!("d{i:03}"))).unwrap();
        }
        let err = resolve_project(huge.path(), &[]).unwrap_err().to_string();
        assert!(err.contains("more than"), "{err}");
    }

    #[test]
    fn test_has_cargo_flag_and_apply_backend_args() {
        assert!(has_cargo_flag(
            &["--manifest-path".into(), "api/Cargo.toml".into()],
            &["--manifest-path"]
        ));
        assert!(has_cargo_flag(
            &["--manifest-path=api/Cargo.toml".into()],
            &["--manifest-path"]
        ));
        assert!(has_cargo_flag(&["-papi".into()], &["-p", "--package"]));
        // Flags after `--` belong to the user binary, not cargo
        assert!(!has_cargo_flag(
            &["--".into(), "--manifest-path".into(), "foo".into()],
            &["--manifest-path"]
        ));

        let backend = BackendTarget {
            working_dir: PathBuf::from("."),
            package: Some("my-api".to_string()),
            bin: Some("server".to_string()),
        };

        let mut cmd = Command::new("cargo");
        cmd.arg("run");
        apply_backend_args(
            &mut cmd,
            &backend,
            &[
                "--release".into(),
                "--".into(),
                "--port".into(),
                "8080".into(),
            ],
        );
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            vec![
                "run",
                "-p",
                "my-api",
                "--bin",
                "server",
                "--release",
                "--",
                "--port",
                "8080"
            ]
        );

        // User-supplied -p and --bin override config defaults
        let mut cmd2 = Command::new("cargo");
        cmd2.arg("run");
        apply_backend_args(
            &mut cmd2,
            &backend,
            &["--package=other".into(), "--bin".into(), "other-bin".into()],
        );
        let args2: Vec<String> = cmd2
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args2, vec!["run", "--package=other", "--bin", "other-bin"]);
    }
}
