//! Package manager detection and frontend output directory inference.

use serde_json::Value;
use std::path::{Path, PathBuf};

/// JavaScript package manager detected for a frontend project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageManager {
    /// npm (`package-lock.json` or default)
    Npm,
    /// pnpm (`pnpm-lock.yaml`)
    Pnpm,
    /// Yarn (`yarn.lock`)
    Yarn,
    /// Bun (`bun.lock` or `bun.lockb`)
    Bun,
}

impl PackageManager {
    /// Executable name for this package manager.
    pub fn program(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::Pnpm => "pnpm",
            Self::Yarn => "yarn",
            Self::Bun => "bun",
        }
    }

    /// Shell command string to install dependencies (e.g., `"pnpm install"`).
    pub fn install_command(self) -> String {
        format!("{} install", self.program())
    }

    /// Command vector to run a `package.json` script (e.g., `["pnpm", "run", "dev"]`).
    pub fn run_script_args(self, script: &str) -> Vec<String> {
        vec![
            self.program().to_string(),
            "run".to_string(),
            script.to_string(),
        ]
    }

    /// Shell command string to run a `package.json` script (e.g., `"pnpm run build"`).
    pub fn run_script_command(self, script: &str) -> String {
        format!("{} run {}", self.program(), script)
    }

    /// Identify a package manager from an explicit command string
    /// (e.g., `"pnpm build"` or `"PORT=4000 bun run dev"`).
    pub fn from_command(cmd: &str) -> Option<Self> {
        let token = cmd.split_whitespace().find(|t| {
            !matches!(t.split_once('='), Some((k, _)) if !k.is_empty() && !k.contains(['/', '\\']))
        })?;
        Self::from_program_token(token)
    }

    /// Identify a package manager from a single program token or path.
    fn from_program_token(token: &str) -> Option<Self> {
        let trimmed = token.trim_matches(['"', '\'']);
        let basename = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
        let lower = basename.to_ascii_lowercase();
        let stem = lower
            .strip_suffix(".cmd")
            .or_else(|| lower.strip_suffix(".exe"))
            .or_else(|| lower.strip_suffix(".bat"))
            .unwrap_or(&lower);
        match stem {
            "npm" => Some(Self::Npm),
            "pnpm" => Some(Self::Pnpm),
            "yarn" | "yarnpkg" => Some(Self::Yarn),
            "bun" => Some(Self::Bun),
            _ => None,
        }
    }

    /// Detect the package manager for `working_dir`, honoring an explicit command first,
    /// then `packageManager` in `package.json`, then lockfiles in `working_dir` (and its
    /// immediate parent for monorepos), defaulting to [`PackageManager::Npm`].
    pub fn detect(working_dir: &Path, explicit_command: Option<&str>) -> Self {
        if let Some(pm) = explicit_command.and_then(Self::from_command) {
            return pm;
        }
        if let Some(pm) = Self::from_package_json_field(working_dir) {
            return pm;
        }
        if let Some(pm) = Self::from_lockfile(working_dir) {
            return pm;
        }
        if let Some(parent) = working_dir.parent() {
            if let Some(pm) = Self::from_lockfile(parent) {
                return pm;
            }
        }
        Self::Npm
    }

    fn from_package_json_field(dir: &Path) -> Option<Self> {
        let content = std::fs::read_to_string(dir.join("package.json")).ok()?;
        let json: Value = serde_json::from_str(&content).ok()?;
        let field = json.get("packageManager")?.as_str()?;
        let name = field.split('@').next().unwrap_or(field).trim();
        Self::from_program_token(name)
    }

    fn from_lockfile(dir: &Path) -> Option<Self> {
        if dir.join("pnpm-lock.yaml").exists() {
            Some(Self::Pnpm)
        } else if dir.join("yarn.lock").exists() {
            Some(Self::Yarn)
        } else if dir.join("bun.lock").exists() || dir.join("bun.lockb").exists() {
            Some(Self::Bun)
        } else if dir.join("package-lock.json").exists() || dir.join("npm-shrinkwrap.json").exists()
        {
            Some(Self::Npm)
        } else {
            None
        }
    }
}

/// Guess the output subdirectory of a frontend that hasn't been built yet.
pub fn default_output_subdir(working_dir: &Path) -> &'static str {
    let package_json =
        std::fs::read_to_string(working_dir.join("package.json")).unwrap_or_default();
    let uses = |package: &str| package_json.contains(&format!("\"{}\"", package));

    if uses("@sveltejs/kit") || uses("react-scripts") {
        "build"
    } else if uses("next") {
        ".next"
    } else {
        "dist"
    }
}

/// Find the output subdirectory relative to `working_dir`.
///
/// Prefers existing output directories (`build`, `dist`, `.next`, `.svelte-kit/output`),
/// falling back to [`default_output_subdir`] when nothing has been built yet.
pub fn find_output_subdir(working_dir: &Path) -> &'static str {
    for candidate in ["build", "dist", ".next", ".svelte-kit/output"] {
        if working_dir.join(candidate).exists() {
            return candidate;
        }
    }
    default_output_subdir(working_dir)
}

/// Infer the full output directory path from `working_dir`.
pub fn infer_output_dir(working_dir: &Path) -> PathBuf {
    working_dir.join(find_output_subdir(working_dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn package_manager_commands_and_detection() {
        for (lockfile, expected) in [
            ("pnpm-lock.yaml", PackageManager::Pnpm),
            ("yarn.lock", PackageManager::Yarn),
            ("bun.lock", PackageManager::Bun),
            ("bun.lockb", PackageManager::Bun),
            ("package-lock.json", PackageManager::Npm),
        ] {
            let dir = TempDir::new().unwrap();
            fs::write(dir.path().join(lockfile), "").unwrap();
            assert_eq!(PackageManager::detect(dir.path(), None), expected);
            assert_eq!(
                expected.install_command(),
                format!("{} install", expected.program())
            );
            assert_eq!(
                expected.run_script_command("build"),
                format!("{} run build", expected.program())
            );
            assert_eq!(
                expected.run_script_args("dev"),
                vec![expected.program(), "run", "dev"]
            );
        }

        // Corepack packageManager field & parent monorepo lockfile & explicit override
        let root = TempDir::new().unwrap();
        let web = root.path().join("web");
        fs::create_dir_all(&web).unwrap();
        fs::write(root.path().join("yarn.lock"), "").unwrap();
        assert_eq!(PackageManager::detect(&web, None), PackageManager::Yarn);

        fs::write(web.join("package.json"), r#"{"packageManager":"pnpm@10"}"#).unwrap();
        assert_eq!(PackageManager::detect(&web, None), PackageManager::Pnpm);
        assert_eq!(
            PackageManager::detect(&web, Some(r#"PORT=3000 C:\bin\bun.exe run dev"#)),
            PackageManager::Bun
        );
        assert_eq!(
            PackageManager::detect(&web, Some("npx vite")),
            PackageManager::Pnpm
        );
    }

    #[test]
    fn infer_output_dir_detects_frameworks_and_existing_dirs() {
        let dir = TempDir::new().unwrap();
        assert_eq!(find_output_subdir(dir.path()), "dist");

        fs::write(
            dir.path().join("package.json"),
            r#"{"dependencies":{"next":"15"}}"#,
        )
        .unwrap();
        assert_eq!(find_output_subdir(dir.path()), ".next");

        fs::write(
            dir.path().join("package.json"),
            r#"{"devDependencies":{"@sveltejs/kit":"2"}}"#,
        )
        .unwrap();
        assert_eq!(find_output_subdir(dir.path()), "build");

        fs::create_dir(dir.path().join("dist")).unwrap();
        assert_eq!(infer_output_dir(dir.path()), dir.path().join("dist"));
    }
}
