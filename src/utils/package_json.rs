//! Package.json parsing and inference utilities

use crate::error::HeisenbergError;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Package.json data structure
#[derive(Debug, Clone)]
pub struct PackageJson {
    /// Scripts defined in package.json
    pub scripts: HashMap<String, String>,
    /// Package name
    pub name: Option<String>,
    /// Package version
    pub version: Option<String>,
}

/// JavaScript package manager detected for a frontend project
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
    /// Executable name for this package manager
    pub fn program(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::Pnpm => "pnpm",
            Self::Yarn => "yarn",
            Self::Bun => "bun",
        }
    }

    /// Shell command string to install dependencies (e.g., `"pnpm install"`)
    pub fn install_command(self) -> String {
        format!("{} install", self.program())
    }

    /// Command vector to run a `package.json` script (e.g., `["pnpm", "run", "dev"]`)
    pub fn run_script_args(self, script: &str) -> Vec<String> {
        vec![
            self.program().to_string(),
            "run".to_string(),
            script.to_string(),
        ]
    }

    /// Shell command string to run a `package.json` script (e.g., `"pnpm run build"`)
    pub fn run_script_command(self, script: &str) -> String {
        format!("{} run {}", self.program(), script)
    }

    /// Identify a package manager from an explicit command string (e.g., `"pnpm build"` or `"PORT=4000 bun run dev"`)
    pub fn from_command(cmd: &str) -> Option<Self> {
        let token = cmd.split_whitespace().find(|t| {
            // Skip leading KEY=VALUE environment assignments
            !matches!(t.split_once('='), Some((k, _)) if !k.is_empty() && !k.contains(['/', '\\']))
        })?;
        Self::from_program_token(token)
    }

    /// Identify a package manager from a single program token or path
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

/// Infer development configuration from a working directory (app directory)
pub fn infer_from_working_dir(working_dir: &Path) -> Result<InferredConfig, HeisenbergError> {
    let package_json_path = find_package_json(working_dir)?;
    let package_json = parse_package_json(&package_json_path)?;
    let package_dir = package_json_path.parent().unwrap_or(working_dir);
    let package_manager = PackageManager::detect(package_dir, None);
    let dev_command = infer_dev_command_with_pm(&package_json, package_manager);

    let dev_port =
        read_vite_config_port(working_dir).unwrap_or_else(|| infer_dev_port(&package_json));

    Ok(InferredConfig {
        working_dir: package_dir.to_path_buf(),
        package_json_path,
        dev_command,
        dev_port,
        dev_url: format!("http://localhost:{}", dev_port),
    })
}

/// Infer development configuration from a build directory path
pub fn infer_from_build_dir(build_dir: &Path) -> Result<InferredConfig, HeisenbergError> {
    let working_dir = infer_working_dir(build_dir)?;
    infer_from_working_dir(&working_dir)
}

/// Infer output directory from working directory
pub fn infer_output_dir(working_dir: &Path) -> PathBuf {
    for candidate in &["build", "dist", ".next", ".svelte-kit/output"] {
        let path = working_dir.join(candidate);
        if path.exists() {
            return path;
        }
    }
    working_dir.join(default_output_subdir(working_dir))
}

/// Guess the output directory of a frontend that hasn't been built yet
///
/// Keep in sync with `default_output_subdir` in heisenberg-macros.
fn default_output_subdir(working_dir: &Path) -> &'static str {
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

/// Inferred configuration from package.json
#[derive(Debug, Clone)]
pub struct InferredConfig {
    /// Working directory containing package.json
    pub working_dir: PathBuf,
    /// Path to the package.json file
    pub package_json_path: PathBuf,
    /// Inferred development command
    pub dev_command: Vec<String>,
    /// Inferred development server port
    pub dev_port: u16,
    /// Inferred development server URL
    pub dev_url: String,
}

/// Infer working directory from build directory path
fn infer_working_dir(build_dir: &Path) -> Result<PathBuf, HeisenbergError> {
    // Before the first build, look for the frontend that will create the directory
    if !build_dir.exists() {
        let existing_ancestor = build_dir
            .ancestors()
            .skip(1)
            .map(|dir| {
                if dir.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    dir
                }
            })
            .find(|dir| dir.exists());
        if let Some(dir) = existing_ancestor {
            if dir.join("package.json").exists() {
                return Ok(dir.to_path_buf());
            }
        }
    }

    let build_dir = build_dir
        .canonicalize()
        .map_err(|e| HeisenbergError::config(
            format!("Cannot resolve build directory: {}", e),
            "• Check if the build directory path exists\n• Ensure you have read permissions\n• Use an absolute path or verify the relative path is correct"
        ))?;

    // Common build directory names to strip
    let build_names = ["dist", "build", "out", "public", "www"];

    if let Some(dir_name) = build_dir.file_name().and_then(|n| n.to_str()) {
        if build_names.contains(&dir_name) {
            if let Some(parent) = build_dir.parent() {
                return Ok(parent.to_path_buf());
            }
        }
    }

    // If not a recognized build directory, use the directory itself
    Ok(build_dir)
}

/// Find package.json by walking up the directory tree
fn find_package_json(start_dir: &Path) -> Result<PathBuf, HeisenbergError> {
    let mut current = start_dir;

    loop {
        let package_json = current.join("package.json");
        if package_json.exists() {
            return Ok(package_json);
        }

        match current.parent() {
            Some(parent) => current = parent,
            None => break,
        }
    }

    Err(HeisenbergError::config(
        format!("No package.json found starting from {}", start_dir.display()),
        "• Ensure package.json exists in your frontend directory\n• Check the embed directory path is correct\n• The search looks in the directory and parent directories\n• Create a package.json with 'npm init' if needed"
    ))
}

/// Parse package.json file
fn parse_package_json(path: &Path) -> Result<PackageJson, HeisenbergError> {
    let content = std::fs::read_to_string(path)
        .map_err(|e| HeisenbergError::config(
            format!("Cannot read package.json: {}", e),
            "• Check file permissions on package.json\n• Ensure the file exists and is readable\n• Verify the path is correct"
        ))?;

    let json: Value = serde_json::from_str(&content)?;

    let scripts = json
        .get("scripts")
        .and_then(|s| s.as_object())
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default();

    let name = json.get("name").and_then(|n| n.as_str()).map(String::from);
    let version = json
        .get("version")
        .and_then(|v| v.as_str())
        .map(String::from);

    Ok(PackageJson {
        scripts,
        name,
        version,
    })
}

/// Find the script that starts the dev server
fn find_dev_script(package_json: &PackageJson) -> Option<&str> {
    ["dev", "start", "serve"]
        .into_iter()
        .find(|name| package_json.scripts.contains_key(*name))
        .or_else(|| {
            package_json
                .scripts
                .keys()
                .map(String::as_str)
                .filter(|name| name.starts_with("dev:"))
                .min()
        })
}

/// Infer development command from package.json scripts using the detected package manager
fn infer_dev_command_with_pm(package_json: &PackageJson, pm: PackageManager) -> Vec<String> {
    let script = find_dev_script(package_json).unwrap_or("dev");
    pm.run_script_args(script)
}

/// Infer development command from package.json scripts
#[cfg(test)]
fn infer_dev_command(package_json: &PackageJson) -> Vec<String> {
    infer_dev_command_with_pm(package_json, PackageManager::Npm)
}

/// Infer development server port from package.json scripts
fn infer_dev_port(package_json: &PackageJson) -> u16 {
    let dev_script = find_dev_script(package_json);

    // Trust the dev script first. Others, like "preview", may use another port.
    if let Some(script) = dev_script.and_then(|name| package_json.scripts.get(name)) {
        if let Some(port) =
            extract_port_from_script(script).or_else(|| default_port_for_script(script))
        {
            return port;
        }
    }

    // The dev script may delegate to another one, so check the rest in a stable order
    let mut others: Vec<(&String, &String)> = package_json
        .scripts
        .iter()
        .filter(|(name, _)| !name.starts_with("preview"))
        .collect();
    others.sort_by_key(|(name, _)| (!name.starts_with("dev"), *name));

    others
        .iter()
        .find_map(|(_, script)| extract_port_from_script(script))
        .or_else(|| {
            others
                .iter()
                .find_map(|(_, script)| default_port_for_script(script))
        })
        .unwrap_or(5173) // Vite default as most common modern tool
}

/// Default port of the tool used in a script
fn default_port_for_script(script: &str) -> Option<u16> {
    if script.contains("vite") {
        Some(5173)
    } else if script.contains("webpack")
        || script.contains("react-scripts")
        || script.contains("next")
    {
        Some(3000)
    } else {
        None
    }
}

/// Try to read port from vite.config.*
fn read_vite_config_port(working_dir: &Path) -> Option<u16> {
    let vite_configs = [
        "vite.config.js",
        "vite.config.ts",
        "vite.config.mjs",
        "vite.config.mts",
        "vite.config.cjs",
        "vite.config.cts",
    ];

    for config_name in &vite_configs {
        let config_path = working_dir.join(config_name);
        if let Ok(content) = std::fs::read_to_string(&config_path) {
            // Strip comments before removing whitespace so commented-out ports are ignored
            let without_comments = strip_js_comments(&content);
            let normalized: String = without_comments
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();

            if let Some(port) = find_server_port(&normalized) {
                return Some(port);
            }
        }
    }
    None
}

/// Remove `//` line comments and `/* ... */` block comments outside JS strings
fn strip_js_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    let mut string_quote: Option<char> = None;

    while let Some(c) = chars.next() {
        if let Some(q) = string_quote {
            out.push(c);
            if c == '\\' {
                if let Some(escaped) = chars.next() {
                    out.push(escaped);
                }
            } else if c == q {
                string_quote = None;
            }
            continue;
        }

        match c {
            '\'' | '"' | '`' => {
                string_quote = Some(c);
                out.push(c);
            }
            '/' if chars.peek() == Some(&'/') => {
                chars.next();
                for next in chars.by_ref() {
                    if next == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                while let Some(next) = chars.next() {
                    if next == '*' && chars.peek() == Some(&'/') {
                        chars.next();
                        break;
                    }
                }
                out.push(' ');
            }
            _ => out.push(c),
        }
    }

    out
}

/// Find `server.port` in a Vite config that has had its whitespace removed
///
/// Ports of nested blocks (`server.hmr`) and other blocks (`preview`) are ignored.
fn find_server_port(config: &str) -> Option<u16> {
    let is_key_start = |pos: usize| {
        config[..pos]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '$')
    };

    let (server, _) = config
        .match_indices("server:{")
        .find(|&(pos, _)| is_key_start(pos))?;
    let body_start = server + "server:{".len();

    let mut depth = 0usize;
    for (offset, c) in config[body_start..].char_indices() {
        let pos = body_start + offset;
        match c {
            '{' => depth += 1,
            '}' if depth == 0 => return None,
            '}' => depth -= 1,
            'p' if depth == 0 && is_key_start(pos) => {
                if let Some(value) = config[pos..].strip_prefix("port:") {
                    let digits = value.find(|c: char| !c.is_ascii_digit());
                    return value[..digits.unwrap_or(value.len())].parse().ok();
                }
            }
            _ => {}
        }
    }
    None
}

/// Extract port number from a script command
pub(crate) fn extract_port_from_script(script: &str) -> Option<u16> {
    // Look for --port, -p, or PORT= patterns
    let patterns = ["--port ", "--port=", "-p ", "-p=", "PORT="];

    for pattern in &patterns {
        if let Some(pos) = script.find(pattern) {
            let after = &script[pos + pattern.len()..];
            if let Some(port_str) = after.split_whitespace().next() {
                if let Ok(port) = port_str.parse::<u16>() {
                    return Some(port);
                }
            }
        }
    }

    None
}

impl InferredConfig {
    /// Create default configuration when inference fails
    pub fn default_for_dir(build_dir: &Path) -> Self {
        // Try to infer working directory, fallback to parent of build dir
        let working_dir = build_dir.parent().unwrap_or(build_dir).to_path_buf();

        Self {
            working_dir,
            package_json_path: PathBuf::new(), // Empty path indicates no package.json found
            dev_command: vec!["npm".to_string(), "run".to_string(), "dev".to_string()],
            dev_port: 5173, // Vite default
            dev_url: "http://localhost:5173".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    // ==================== extract_port_from_script tests ====================

    #[test]
    fn test_extract_port_with_double_dash_space() {
        assert_eq!(extract_port_from_script("vite --port 3000"), Some(3000));
    }

    #[test]
    fn test_extract_port_with_double_dash_equals() {
        assert_eq!(extract_port_from_script("vite --port=4000"), Some(4000));
    }

    #[test]
    fn test_extract_port_with_short_flag_space() {
        assert_eq!(extract_port_from_script("vite -p 5000"), Some(5000));
    }

    #[test]
    fn test_extract_port_with_short_flag_equals() {
        assert_eq!(extract_port_from_script("vite -p=6000"), Some(6000));
    }

    #[test]
    fn test_extract_port_with_env_var() {
        assert_eq!(
            extract_port_from_script("PORT=8080 node server.js"),
            Some(8080)
        );
    }

    #[test]
    fn test_extract_port_no_port_specified() {
        assert_eq!(extract_port_from_script("vite"), None);
    }

    #[test]
    fn test_extract_port_invalid_port_number() {
        // Port after flag is not a number
        assert_eq!(extract_port_from_script("vite --port abc"), None);
    }

    #[test]
    fn test_extract_port_in_complex_script() {
        assert_eq!(
            extract_port_from_script("cross-env NODE_ENV=dev vite --port 3001 --host"),
            Some(3001)
        );
    }

    // ==================== infer_dev_command tests ====================

    #[test]
    fn test_infer_dev_command_prefers_dev() {
        let mut scripts = HashMap::new();
        scripts.insert("dev".to_string(), "vite".to_string());
        scripts.insert("start".to_string(), "node server.js".to_string());
        scripts.insert("serve".to_string(), "serve -s build".to_string());

        let pkg = PackageJson {
            scripts,
            name: None,
            version: None,
        };

        assert_eq!(infer_dev_command(&pkg), vec!["npm", "run", "dev"]);
    }

    #[test]
    fn test_infer_dev_command_falls_back_to_start() {
        let mut scripts = HashMap::new();
        scripts.insert("start".to_string(), "node server.js".to_string());
        scripts.insert("serve".to_string(), "serve -s build".to_string());

        let pkg = PackageJson {
            scripts,
            name: None,
            version: None,
        };

        assert_eq!(infer_dev_command(&pkg), vec!["npm", "run", "start"]);
    }

    #[test]
    fn test_infer_dev_command_falls_back_to_serve() {
        let mut scripts = HashMap::new();
        scripts.insert("serve".to_string(), "serve -s build".to_string());

        let pkg = PackageJson {
            scripts,
            name: None,
            version: None,
        };

        assert_eq!(infer_dev_command(&pkg), vec!["npm", "run", "serve"]);
    }

    #[test]
    fn test_infer_dev_command_matches_dev_prefixed() {
        let mut scripts = HashMap::new();
        scripts.insert("dev:client".to_string(), "vite".to_string());

        let pkg = PackageJson {
            scripts,
            name: None,
            version: None,
        };

        assert_eq!(infer_dev_command(&pkg), vec!["npm", "run", "dev:client"]);
    }

    #[test]
    fn test_infer_dev_command_default_fallback() {
        let pkg = PackageJson {
            scripts: HashMap::new(),
            name: None,
            version: None,
        };

        assert_eq!(infer_dev_command(&pkg), vec!["npm", "run", "dev"]);
    }

    // ==================== infer_dev_port tests ====================

    #[test]
    fn test_infer_dev_port_from_script() {
        let mut scripts = HashMap::new();
        scripts.insert("dev".to_string(), "vite --port 4200".to_string());

        let pkg = PackageJson {
            scripts,
            name: None,
            version: None,
        };

        assert_eq!(infer_dev_port(&pkg), 4200);
    }

    #[test]
    fn test_infer_dev_port_vite_default() {
        let mut scripts = HashMap::new();
        scripts.insert("dev".to_string(), "vite".to_string());

        let pkg = PackageJson {
            scripts,
            name: None,
            version: None,
        };

        assert_eq!(infer_dev_port(&pkg), 5173);
    }

    #[test]
    fn test_infer_dev_port_webpack_default() {
        let mut scripts = HashMap::new();
        scripts.insert("dev".to_string(), "webpack serve".to_string());

        let pkg = PackageJson {
            scripts,
            name: None,
            version: None,
        };

        assert_eq!(infer_dev_port(&pkg), 3000);
    }

    #[test]
    fn test_infer_dev_port_react_scripts_default() {
        let mut scripts = HashMap::new();
        scripts.insert("start".to_string(), "react-scripts start".to_string());

        let pkg = PackageJson {
            scripts,
            name: None,
            version: None,
        };

        assert_eq!(infer_dev_port(&pkg), 3000);
    }

    #[test]
    fn test_infer_dev_port_next_default() {
        let mut scripts = HashMap::new();
        scripts.insert("dev".to_string(), "next dev".to_string());

        let pkg = PackageJson {
            scripts,
            name: None,
            version: None,
        };

        assert_eq!(infer_dev_port(&pkg), 3000);
    }

    #[test]
    fn test_infer_dev_port_empty_scripts_fallback() {
        let pkg = PackageJson {
            scripts: HashMap::new(),
            name: None,
            version: None,
        };

        assert_eq!(infer_dev_port(&pkg), 5173);
    }

    // ==================== read_vite_config_port tests ====================

    #[test]
    fn test_read_vite_config_port_js() {
        let temp_dir = TempDir::new().unwrap();
        let config_content = r#"
            export default {
                server: {
                    port: 4000
                }
            }
        "#;
        fs::write(temp_dir.path().join("vite.config.js"), config_content).unwrap();

        assert_eq!(read_vite_config_port(temp_dir.path()), Some(4000));
    }

    #[test]
    fn test_read_vite_config_port_ts() {
        let temp_dir = TempDir::new().unwrap();
        let config_content = r#"
            import { defineConfig } from 'vite'
            export default defineConfig({
                server: {
                    port: 5000
                }
            })
        "#;
        fs::write(temp_dir.path().join("vite.config.ts"), config_content).unwrap();

        assert_eq!(read_vite_config_port(temp_dir.path()), Some(5000));
    }

    #[test]
    fn test_read_vite_config_port_mjs() {
        let temp_dir = TempDir::new().unwrap();
        let config_content = "export default { server: { port: 6000 } }";
        fs::write(temp_dir.path().join("vite.config.mjs"), config_content).unwrap();

        assert_eq!(read_vite_config_port(temp_dir.path()), Some(6000));
    }

    #[test]
    fn test_read_vite_config_port_no_port() {
        let temp_dir = TempDir::new().unwrap();
        let config_content = "export default { plugins: [] }";
        fs::write(temp_dir.path().join("vite.config.js"), config_content).unwrap();

        assert_eq!(read_vite_config_port(temp_dir.path()), None);
    }

    #[test]
    fn test_read_vite_config_port_no_config_file() {
        let temp_dir = TempDir::new().unwrap();
        assert_eq!(read_vite_config_port(temp_dir.path()), None);
    }

    #[test]
    fn test_find_server_port_ignores_other_blocks() {
        for (config, expected) in [
            ("{preview:{port:4173},server:{port:3001}}", Some(3001)),
            ("{server:{hmr:{port:24678},port:3001}}", Some(3001)),
            ("{server:{hmr:{port:24678}}}", None),
            ("{preview:{port:4173}}", None),
            ("{server:{strictPort:true,port:3001}}", Some(3001)),
            ("{server:{port:PORT}}", None),
        ] {
            assert_eq!(find_server_port(config), expected, "{config}");
        }
    }

    #[test]
    fn test_read_vite_config_port_ignores_comments() {
        let temp_dir = TempDir::new().unwrap();
        let config_content = r#"
            export default {
                // server: { port: 9999 },
                /* server: {
                    port: 8888
                }, */
                server: {
                    // port: 4000,
                    /* port: 4001, */
                    port: 5174
                }
            }
        "#;
        fs::write(temp_dir.path().join("vite.config.js"), config_content).unwrap();

        assert_eq!(read_vite_config_port(temp_dir.path()), Some(5174));
    }

    #[test]
    fn test_read_vite_config_port_mts_and_cjs() {
        for filename in ["vite.config.mts", "vite.config.cjs", "vite.config.cts"] {
            let temp_dir = TempDir::new().unwrap();
            fs::write(
                temp_dir.path().join(filename),
                "export default { server: { port: 6123 } }",
            )
            .unwrap();
            assert_eq!(
                read_vite_config_port(temp_dir.path()),
                Some(6123),
                "{filename}"
            );
        }
    }

    #[test]
    fn test_infer_from_working_dir_detects_package_manager() {
        for (lockfile, expected_pm) in [
            ("pnpm-lock.yaml", "pnpm"),
            ("yarn.lock", "yarn"),
            ("bun.lock", "bun"),
            ("bun.lockb", "bun"),
            ("package-lock.json", "npm"),
        ] {
            let temp_dir = TempDir::new().unwrap();
            fs::write(
                temp_dir.path().join("package.json"),
                r#"{"scripts":{"dev":"vite"}}"#,
            )
            .unwrap();
            fs::write(temp_dir.path().join(lockfile), "").unwrap();

            let inferred = infer_from_working_dir(temp_dir.path()).unwrap();
            assert_eq!(
                inferred.dev_command,
                vec![expected_pm, "run", "dev"],
                "lockfile {lockfile}"
            );
        }

        // packageManager field in package.json (Corepack)
        let temp_dir = TempDir::new().unwrap();
        fs::write(
            temp_dir.path().join("package.json"),
            r#"{"packageManager":"pnpm@10.0.0","scripts":{"dev":"vite"}}"#,
        )
        .unwrap();
        let inferred = infer_from_working_dir(temp_dir.path()).unwrap();
        assert_eq!(inferred.dev_command, vec!["pnpm", "run", "dev"]);
    }

    #[test]
    fn test_package_manager_detect_priority_and_monorepo() {
        let root = TempDir::new().unwrap();
        let web = root.path().join("web");
        fs::create_dir_all(&web).unwrap();
        fs::write(root.path().join("pnpm-lock.yaml"), "").unwrap();
        fs::write(web.join("package.json"), "{}").unwrap();

        // Inherits lockfile from parent directory (monorepo)
        assert_eq!(PackageManager::detect(&web, None), PackageManager::Pnpm);

        // Explicit command overrides lockfile & handles env prefixes + Windows .cmd
        assert_eq!(
            PackageManager::detect(&web, Some("PORT=4000 bun run dev")),
            PackageManager::Bun
        );
        assert_eq!(
            PackageManager::detect(&web, Some(r#"C:\tools\yarn.cmd dev"#)),
            PackageManager::Yarn
        );
        // Non-package-manager explicit command falls back to detected lockfile
        assert_eq!(
            PackageManager::detect(&web, Some("npx vite")),
            PackageManager::Pnpm
        );
    }

    #[test]
    fn test_infer_dev_port_ignores_preview_port() {
        let pkg = |scripts: &[(&str, &str)]| PackageJson {
            scripts: scripts
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            name: None,
            version: None,
        };
        let preview = ("preview", "vite preview --port 4173");

        assert_eq!(infer_dev_port(&pkg(&[("dev", "vite"), preview])), 5173);
        // The dev script delegates to another script
        assert_eq!(
            infer_dev_port(&pkg(&[
                ("dev", "run-p dev:*"),
                ("dev:web", "vite --port 4200"),
                preview
            ])),
            4200
        );
    }

    #[test]
    fn test_infer_from_unbuilt_and_custom_build_dirs() {
        let temp_dir = TempDir::new().unwrap();
        let scripts = r#"{"scripts":{"dev":"vite --port 4200"}}"#;
        fs::write(temp_dir.path().join("package.json"), scripts).unwrap();

        // Not built yet
        for dir in ["dist", ".svelte-kit/output"] {
            let inferred = infer_from_build_dir(&temp_dir.path().join(dir)).unwrap();
            assert_eq!(inferred.dev_port, 4200);
            assert_eq!(inferred.working_dir, temp_dir.path());
        }

        // Built into a directory with an unrecognized name
        let custom = temp_dir.path().join("custom-build");
        fs::create_dir(&custom).unwrap();
        let inferred = infer_from_build_dir(&custom).unwrap();
        assert_eq!(
            inferred.working_dir,
            temp_dir.path().canonicalize().unwrap()
        );
    }

    // ==================== infer_output_dir tests ====================

    #[test]
    fn test_infer_output_dir_prefers_build() {
        let temp_dir = TempDir::new().unwrap();
        fs::create_dir(temp_dir.path().join("build")).unwrap();
        fs::create_dir(temp_dir.path().join("dist")).unwrap();

        let result = infer_output_dir(temp_dir.path());
        assert!(result.ends_with("build"));
    }

    #[test]
    fn test_infer_output_dir_falls_back_to_dist() {
        let temp_dir = TempDir::new().unwrap();
        fs::create_dir(temp_dir.path().join("dist")).unwrap();

        let result = infer_output_dir(temp_dir.path());
        assert!(result.ends_with("dist"));
    }

    #[test]
    fn test_infer_output_dir_finds_next() {
        let temp_dir = TempDir::new().unwrap();
        fs::create_dir(temp_dir.path().join(".next")).unwrap();

        let result = infer_output_dir(temp_dir.path());
        assert!(result.ends_with(".next"));
    }

    #[test]
    fn test_infer_output_dir_finds_sveltekit() {
        let temp_dir = TempDir::new().unwrap();
        fs::create_dir_all(temp_dir.path().join(".svelte-kit/output")).unwrap();

        let result = infer_output_dir(temp_dir.path());
        assert!(result.ends_with("output"));
    }

    #[test]
    fn test_infer_output_dir_default_fallback() {
        let temp_dir = TempDir::new().unwrap();

        let result = infer_output_dir(temp_dir.path());
        assert!(result.ends_with("dist"));
    }

    // ==================== infer_working_dir tests ====================

    #[test]
    fn test_infer_working_dir_strips_dist() {
        let temp_dir = TempDir::new().unwrap();
        let dist_dir = temp_dir.path().join("dist");
        fs::create_dir(&dist_dir).unwrap();

        let result = infer_working_dir(&dist_dir).unwrap();
        assert_eq!(
            result.canonicalize().unwrap(),
            temp_dir.path().canonicalize().unwrap()
        );
    }

    #[test]
    fn test_infer_working_dir_strips_build() {
        let temp_dir = TempDir::new().unwrap();
        let build_dir = temp_dir.path().join("build");
        fs::create_dir(&build_dir).unwrap();

        let result = infer_working_dir(&build_dir).unwrap();
        assert_eq!(
            result.canonicalize().unwrap(),
            temp_dir.path().canonicalize().unwrap()
        );
    }

    #[test]
    fn test_infer_working_dir_strips_out() {
        let temp_dir = TempDir::new().unwrap();
        let out_dir = temp_dir.path().join("out");
        fs::create_dir(&out_dir).unwrap();

        let result = infer_working_dir(&out_dir).unwrap();
        assert_eq!(
            result.canonicalize().unwrap(),
            temp_dir.path().canonicalize().unwrap()
        );
    }

    #[test]
    fn test_infer_working_dir_keeps_unrecognized() {
        let temp_dir = TempDir::new().unwrap();
        let custom_dir = temp_dir.path().join("custom");
        fs::create_dir(&custom_dir).unwrap();

        let result = infer_working_dir(&custom_dir).unwrap();
        assert_eq!(
            result.canonicalize().unwrap(),
            custom_dir.canonicalize().unwrap()
        );
    }

    #[test]
    fn test_infer_working_dir_nonexistent() {
        let result = infer_working_dir(Path::new("/nonexistent/path/dist"));
        assert!(result.is_err());
    }

    // ==================== find_package_json tests ====================

    #[test]
    fn test_find_package_json_in_same_dir() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(temp_dir.path().join("package.json"), "{}").unwrap();

        let result = find_package_json(temp_dir.path()).unwrap();
        assert!(result.ends_with("package.json"));
    }

    #[test]
    fn test_find_package_json_in_parent() {
        let temp_dir = TempDir::new().unwrap();
        let sub_dir = temp_dir.path().join("sub");
        fs::create_dir(&sub_dir).unwrap();
        fs::write(temp_dir.path().join("package.json"), "{}").unwrap();

        let result = find_package_json(&sub_dir).unwrap();
        assert!(result.ends_with("package.json"));
    }

    #[test]
    fn test_find_package_json_walks_up_tree() {
        let temp_dir = TempDir::new().unwrap();
        let deep_dir = temp_dir.path().join("a/b/c");
        fs::create_dir_all(&deep_dir).unwrap();
        fs::write(temp_dir.path().join("package.json"), "{}").unwrap();

        let result = find_package_json(&deep_dir).unwrap();
        assert!(result.ends_with("package.json"));
    }

    #[test]
    fn test_find_package_json_not_found() {
        let temp_dir = TempDir::new().unwrap();
        let result = find_package_json(temp_dir.path());
        assert!(result.is_err());
    }

    // ==================== parse_package_json tests ====================

    #[test]
    fn test_parse_package_json_full() {
        let temp_dir = TempDir::new().unwrap();
        let content = r#"{
            "name": "my-app",
            "version": "1.0.0",
            "scripts": {
                "dev": "vite",
                "build": "vite build"
            }
        }"#;
        let path = temp_dir.path().join("package.json");
        fs::write(&path, content).unwrap();

        let result = parse_package_json(&path).unwrap();
        assert_eq!(result.name, Some("my-app".to_string()));
        assert_eq!(result.version, Some("1.0.0".to_string()));
        assert_eq!(result.scripts.get("dev"), Some(&"vite".to_string()));
    }

    #[test]
    fn test_parse_package_json_minimal() {
        let temp_dir = TempDir::new().unwrap();
        let content = "{}";
        let path = temp_dir.path().join("package.json");
        fs::write(&path, content).unwrap();

        let result = parse_package_json(&path).unwrap();
        assert_eq!(result.name, None);
        assert_eq!(result.version, None);
        assert!(result.scripts.is_empty());
    }

    #[test]
    fn test_parse_package_json_missing_scripts() {
        let temp_dir = TempDir::new().unwrap();
        let content = r#"{"name": "test"}"#;
        let path = temp_dir.path().join("package.json");
        fs::write(&path, content).unwrap();

        let result = parse_package_json(&path).unwrap();
        assert!(result.scripts.is_empty());
    }

    #[test]
    fn test_parse_package_json_invalid_json() {
        let temp_dir = TempDir::new().unwrap();
        let content = "not valid json";
        let path = temp_dir.path().join("package.json");
        fs::write(&path, content).unwrap();

        let result = parse_package_json(&path);
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_package_json_nonexistent() {
        let result = parse_package_json(Path::new("/nonexistent/package.json"));
        assert!(result.is_err());
    }

    // ==================== InferredConfig::default_for_dir tests ====================

    #[test]
    fn test_inferred_config_default_for_dir() {
        let temp_dir = TempDir::new().unwrap();
        let build_dir = temp_dir.path().join("build");

        let config = InferredConfig::default_for_dir(&build_dir);

        assert_eq!(config.working_dir, temp_dir.path());
        assert!(config.package_json_path.as_os_str().is_empty());
        assert_eq!(config.dev_command, vec!["npm", "run", "dev"]);
        assert_eq!(config.dev_port, 5173);
        assert_eq!(config.dev_url, "http://localhost:5173");
    }
}
