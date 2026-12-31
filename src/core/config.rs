//! Configuration types and builder API

use crate::core::mode::{detect_mode, Mode};
use crate::utils::package_json::extract_port_from_script;
#[cfg(feature = "logging")]
use tracing::{debug, info};

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Main configuration builder for Heisenberg
#[derive(Debug, Clone)]
pub struct Heisenberg {
    /// SPA route configurations
    pub routes: Vec<SpaRouteConfig>,
    /// Global settings
    pub global_settings: GlobalSettings,
    /// Mode override (None = auto-detect)
    pub mode_override: Option<Mode>,
}

/// Global settings for Heisenberg
#[derive(Debug, Clone)]
pub struct GlobalSettings {
    /// Interval between health checks while waiting for a dev server to start
    pub health_check_interval: Duration,
    /// Proxy timeout for requests
    pub proxy_timeout: Duration,
    /// Process startup timeout
    pub process_startup_timeout: Duration,
}

impl Default for GlobalSettings {
    fn default() -> Self {
        Self {
            health_check_interval: Duration::from_millis(500),
            proxy_timeout: Duration::from_secs(30),
            process_startup_timeout: Duration::from_secs(30),
        }
    }
}

/// Configuration for a single SPA route
#[derive(Debug, Clone)]
pub struct SpaRouteConfig {
    /// Route pattern (e.g., "/*", "/admin/*")
    pub pattern: String,
    /// Directory containing embedded assets
    pub embed_dir: PathBuf,
    /// Development proxy URL
    pub dev_proxy_url: String,
    /// Development command to run (e.g., ["npm", "run", "dev"])
    pub dev_command: Vec<String>,
    /// Working directory for the dev command
    pub working_dir: PathBuf,
    /// Fallback file for SPA routing (e.g., "index.html")
    pub fallback_file: Option<String>,
    /// Whether to open browser automatically in development mode
    pub open_browser: bool,
}

impl SpaRouteConfig {
    /// Validate this route configuration
    pub fn validate(&self) -> Result<(), crate::error::HeisenbergError> {
        // Validate pattern
        if self.pattern.is_empty() {
            return Err(crate::error::HeisenbergError::config(
                "Route pattern cannot be empty",
                "• Use '/*' to match all paths\n• Use '/app/*' to match paths starting with /app/\n• Patterns must start with '/' and can use '*' wildcards"
            ));
        }

        // Validate dev command
        if self.dev_command.is_empty() {
            return Err(crate::error::HeisenbergError::config(
                "Development command cannot be empty",
                "• Common commands: ['npm', 'run', 'dev'] or ['yarn', 'dev']\n• Check your package.json scripts section\n• Use .dev_command() to specify a custom command"
            ));
        }

        // Validate dev proxy URL
        if self.dev_proxy_url.is_empty() {
            return Err(crate::error::HeisenbergError::config(
                "Development proxy URL cannot be empty",
                "• Common URLs: 'http://localhost:3000' (React/Next.js)\n• Or: 'http://localhost:5173' (Vite)\n• Use .dev_server() to specify the URL"
            ));
        }

        // Basic URL validation
        if !self.dev_proxy_url.starts_with("http://") && !self.dev_proxy_url.starts_with("https://")
        {
            return Err(crate::error::HeisenbergError::config(
                format!("Development proxy URL must start with http:// or https://: {}", self.dev_proxy_url),
                "• Use 'http://localhost:3000' for local development\n• Use 'https://...' only if your dev server uses HTTPS\n• Check your frontend dev server configuration"
            ));
        }

        Ok(())
    }
}

/// Builder for configuring SPA routes
#[derive(Debug)]
pub struct SpaRouteBuilder {
    heisenberg: Heisenberg,
    route_index: usize,
}

impl SpaRouteBuilder {
    /// Set whether to open browser automatically in development mode
    pub fn open_browser(mut self, open: bool) -> Self {
        if let Some(route) = self.heisenberg.routes.get_mut(self.route_index) {
            route.open_browser = open;
        }
        self
    }

    /// Set the development proxy URL where the frontend dev server runs.
    ///
    /// This is auto-discovered from `heisenberg.toml` or `vite.config.js`,
    /// but can be overridden for advanced use cases.
    pub fn dev_server(mut self, url: &str) -> Self {
        if let Some(route) = self.heisenberg.routes.get_mut(self.route_index) {
            route.dev_proxy_url = url.to_string();
        }
        self
    }

    /// Set the development command to start the frontend dev server.
    ///
    /// This is auto-discovered from `heisenberg.toml` or `package.json`,
    /// but can be overridden for advanced use cases.
    pub fn dev_command<I, S>(mut self, command: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        if let Some(route) = self.heisenberg.routes.get_mut(self.route_index) {
            route.dev_command = command
                .into_iter()
                .map(|s| s.as_ref().to_string())
                .collect();
        }
        self
    }

    /// Set the working directory for the dev command
    pub fn working_dir<P: Into<PathBuf>>(mut self, dir: P) -> Self {
        if let Some(route) = self.heisenberg.routes.get_mut(self.route_index) {
            route.working_dir = dir.into();
        }
        self
    }

    /// Set the fallback file for SPA routing
    pub fn fallback_file<S: Into<String>>(mut self, file: S) -> Self {
        if let Some(route) = self.heisenberg.routes.get_mut(self.route_index) {
            route.fallback_file = Some(file.into());
        }
        self
    }

    /// Set the route pattern
    pub fn pattern<S: Into<String>>(mut self, pattern: S) -> Self {
        if let Some(route) = self.heisenberg.routes.get_mut(self.route_index) {
            route.pattern = pattern.into();
        }
        self
    }

    /// Add another SPA route with pattern and embedded assets
    pub fn route(self, pattern: &str, embedded_spa: crate::EmbeddedSpa) -> SpaRouteBuilder {
        self.heisenberg.route(pattern, embedded_spa)
    }

    /// Finish building and return the Heisenberg config
    pub fn build(self) -> Heisenberg {
        // Note: We don't validate here to keep the API simple
        // Users can call validate() explicitly if needed
        self.heisenberg
    }
}

impl Default for Heisenberg {
    fn default() -> Self {
        Self::new()
    }
}

impl Heisenberg {
    /// Create a new Heisenberg configuration with sensible defaults.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use heisenberg::{EmbeddedSpa, Heisenberg};
    ///
    /// let spa = EmbeddedSpa::new("./dist", "");
    /// let config = Heisenberg::new()
    ///     .route("/*", spa)
    ///     .build();
    /// ```
    pub fn new() -> Self {
        Self {
            routes: Vec::new(),
            global_settings: GlobalSettings::default(),
            mode_override: None,
        }
    }

    /// Add a SPA route with pattern and embedded assets
    ///
    /// # Arguments
    ///
    /// * `pattern` - Route pattern (e.g., `"/*"`, `"/admin/*"`)
    /// * `embedded_spa` - Handle from `embed_spa!()` macro
    ///
    /// # Examples
    ///
    /// ```ignore
    /// let admin = heisenberg::embed_spa!("./web/admin");
    /// let user = heisenberg::embed_spa!("./web/user");
    ///
    /// let config = Heisenberg::new()
    ///     .route("/admin/*", admin)
    ///     .route("/*", user)
    ///     .build();
    /// ```
    pub fn route(mut self, pattern: &str, embedded_spa: crate::EmbeddedSpa) -> SpaRouteBuilder {
        let embed_dir = embedded_spa.build_path();

        // Try to load config from heisenberg.toml, then infer from directory
        let (dev_proxy_url, dev_command, working_dir) = Self::discover_spa_config(&embedded_spa);

        let route = SpaRouteConfig {
            pattern: pattern.to_string(),
            embed_dir,
            dev_proxy_url,
            dev_command,
            working_dir,
            fallback_file: Some("index.html".to_string()),
            open_browser: false,
        };
        self.routes.push(route);
        let route_index = self.routes.len() - 1;

        SpaRouteBuilder {
            heisenberg: self,
            route_index,
        }
    }

    fn discover_spa_config(embedded_spa: &crate::EmbeddedSpa) -> (String, Vec<String>, PathBuf) {
        Self::discover_spa_config_in(Path::new("."), embedded_spa)
    }

    fn discover_spa_config_in(
        base_dir: &Path,
        embedded_spa: &crate::EmbeddedSpa,
    ) -> (String, Vec<String>, PathBuf) {
        let embed_dir = embedded_spa.build_path();

        // 1. Try to locate heisenberg.toml (walking up to .git, or via EmbeddedSpa::config_dir)
        let config_path = heisenberg_config::find_config_file(base_dir).or_else(|| {
            let rel = embedded_spa.config_dir()?;
            let candidate = base_dir.join(rel).join("heisenberg.toml");
            candidate.is_file().then_some(candidate)
        });

        if let Some(config_path) = config_path {
            let config_dir = config_path.parent().unwrap_or(base_dir);
            match crate::config::HeisenbergConfig::from_file(&config_path) {
                Ok(config) => {
                    let matched_spa = embedded_spa
                        .spa_name()
                        .and_then(|name| config.find_spa(Some(name)))
                        .or_else(|| {
                            if embedded_spa.from_config {
                                config.find_spa(None)
                            } else {
                                None
                            }
                        })
                        .or_else(|| {
                            config.spas().into_iter().find(|spa| {
                                let resolved = spa.resolved_output_dir(config_dir);
                                heisenberg_config::same_relative_path(&resolved, &embed_dir)
                                    || heisenberg_config::same_relative_path(
                                        &heisenberg_config::rebase_relative_path(
                                            base_dir,
                                            &config_dir.join(&resolved),
                                        ),
                                        &embed_dir,
                                    )
                            })
                        });

                    if let Some(spa) = matched_spa {
                        return Self::resolve_spa_config_in(base_dir, config_dir, spa);
                    }
                }
                Err(e) => eprintln!("⚠️  Ignoring heisenberg.toml: {}", e),
            }
        }

        // 2. Try to infer from directory structure
        let full_embed_dir = if embed_dir.is_absolute() {
            embed_dir.clone()
        } else {
            base_dir.join(&embed_dir)
        };
        if let Ok(inferred) = crate::utils::infer_from_build_dir(&full_embed_dir) {
            return (inferred.dev_url, inferred.dev_command, inferred.working_dir);
        }

        // 3. Fallback defaults
        let working_dir = embed_dir.parent().unwrap_or(&embed_dir).to_path_buf();
        (
            "http://localhost:5173".to_string(),
            vec!["npm".to_string(), "run".to_string(), "dev".to_string()],
            working_dir,
        )
    }

    fn resolve_spa_config_in(
        base_dir: &Path,
        config_dir: &Path,
        spa: &crate::config::toml_config::SpaConfig,
    ) -> (String, Vec<String>, PathBuf) {
        let infer_dir = if spa.working_dir.is_absolute() {
            spa.working_dir.clone()
        } else {
            config_dir.join(&spa.working_dir)
        };
        let inferred = crate::utils::infer_from_working_dir(&infer_dir).ok();

        let dev_url = spa
            .dev_server
            .clone()
            .or_else(|| {
                let port = extract_port_from_script(spa.dev_command.as_deref()?)?;
                Some(format!("http://localhost:{}", port))
            })
            .or_else(|| inferred.as_ref().map(|i| i.dev_url.clone()))
            .unwrap_or_else(|| "http://localhost:5173".to_string());

        let dev_command = spa
            .dev_command
            .as_deref()
            .map(split_command_line)
            .filter(|parts| !parts.is_empty())
            .or_else(|| inferred.map(|i| i.dev_command))
            .unwrap_or_else(|| vec!["npm".to_string(), "run".to_string(), "dev".to_string()]);

        let working_dir = if config_dir == base_dir || spa.working_dir.is_absolute() {
            spa.working_dir.clone()
        } else {
            heisenberg_config::rebase_relative_path(base_dir, &infer_dir)
        };

        (dev_url, dev_command, working_dir)
    }

    /// Get the routes
    pub fn routes(&self) -> &[SpaRouteConfig] {
        &self.routes
    }

    /// Set the interval between health checks while waiting for a dev server to start
    pub fn health_check_interval(mut self, interval: Duration) -> Self {
        self.global_settings.health_check_interval = interval;
        self
    }

    /// Set global proxy timeout
    pub fn proxy_timeout(mut self, timeout: Duration) -> Self {
        self.global_settings.proxy_timeout = timeout;
        self
    }

    /// Set global process startup timeout
    pub fn process_startup_timeout(mut self, timeout: Duration) -> Self {
        self.global_settings.process_startup_timeout = timeout;
        self
    }

    /// Override mode detection. Takes precedence over `HEISENBERG_MODE`.
    pub fn mode_override(mut self, mode: Mode) -> Self {
        self.mode_override = Some(mode);
        self
    }

    /// Get the operating mode: the override if set, otherwise the detected mode
    pub fn mode(&self) -> Mode {
        self.mode_override.unwrap_or_else(detect_mode)
    }

    /// Get global settings
    pub fn global_settings(&self) -> &GlobalSettings {
        &self.global_settings
    }

    /// Validate the configuration
    pub fn validate(&self) -> Result<(), crate::error::HeisenbergError> {
        #[cfg(feature = "logging")]
        info!(
            routes = self.routes.len(),
            mode_override = ?self.mode_override,
            "Validating Heisenberg configuration"
        );

        // Check for duplicate patterns
        let mut patterns = std::collections::HashSet::new();
        for route in &self.routes {
            if !patterns.insert(&route.pattern) {
                #[cfg(feature = "logging")]
                debug!(pattern = %route.pattern, "Duplicate route pattern detected");
                return Err(crate::error::HeisenbergError::config(
                    format!("Duplicate route pattern: {}", route.pattern),
                    "• Each route pattern must be unique\n• Use different patterns like '/app/*' and '/admin/*'\n• Remove duplicate .route() calls with the same pattern"
                ));
            }
        }

        // Validate each route
        for route in &self.routes {
            #[cfg(feature = "logging")]
            debug!(
                pattern = %route.pattern,
                embed_dir = %route.embed_dir.display(),
                dev_proxy_url = %route.dev_proxy_url,
                "Validating route configuration"
            );
            route.validate()?;
        }

        #[cfg(feature = "logging")]
        info!("Configuration validation successful");
        Ok(())
    }
}

/// Split a command string into argv tokens, honoring single and double quotes.
///
/// Backslashes escape whitespace, quotes, or backslashes outside single quotes,
/// while preserving backslashes before other characters (such as Windows paths).
fn split_command_line(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        match quote {
            Some('\'') => {
                if c == '\'' {
                    quote = None;
                } else {
                    current.push(c);
                }
            }
            Some('"') => {
                if c == '"' {
                    quote = None;
                } else if c == '\\' {
                    if let Some(&next) = chars.peek() {
                        if matches!(next, '"' | '\\') {
                            current.push(chars.next().unwrap());
                            continue;
                        }
                    }
                    current.push(c);
                } else {
                    current.push(c);
                }
            }
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    in_token = true;
                }
                '\\' => {
                    in_token = true;
                    if let Some(&next) = chars.peek() {
                        if next.is_whitespace() || matches!(next, '\'' | '"' | '\\') {
                            current.push(chars.next().unwrap());
                            continue;
                        }
                    }
                    current.push(c);
                }
                c if c.is_whitespace() => {
                    if in_token {
                        args.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                }
                _ => {
                    in_token = true;
                    current.push(c);
                }
            },
            Some(_) => unreachable!(),
        }
    }

    if in_token {
        args.push(current);
    }

    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::toml_config::SpaConfig;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn resolve_spa_config_preserves_quoted_dev_command_and_ignores_blank() {
        let dir = TempDir::new().unwrap();
        let spa = SpaConfig {
            name: None,
            working_dir: PathBuf::from("./nonexistent"),
            output_dir: Some(PathBuf::from("./nonexistent/dist")),
            dev_command: Some(r#"sh -c 'echo hello && vite --config "my config.js"'"#.to_string()),
            build_command: None,
            dev_server: Some("http://localhost:5173".to_string()),
        };

        let (_, cmd, _) = Heisenberg::resolve_spa_config_in(dir.path(), dir.path(), &spa);
        assert_eq!(
            cmd,
            vec!["sh", "-c", r#"echo hello && vite --config "my config.js""#]
        );

        let windows_spa = SpaConfig {
            dev_command: Some(r#"node .\scripts\dev.js --flag "a \"quoted\" arg""#.to_string()),
            ..spa.clone()
        };
        let (_, cmd, _) = Heisenberg::resolve_spa_config_in(dir.path(), dir.path(), &windows_spa);
        assert_eq!(
            cmd,
            vec!["node", r#".\scripts\dev.js"#, "--flag", r#"a "quoted" arg"#]
        );

        let blank_spa = SpaConfig {
            dev_command: Some("   ".to_string()),
            ..spa
        };
        let (_, cmd, _) = Heisenberg::resolve_spa_config_in(dir.path(), dir.path(), &blank_spa);
        assert_eq!(cmd, vec!["npm", "run", "dev"]);
    }

    #[test]
    fn missing_dev_fields_in_toml_are_inferred_from_package_json_and_vite() {
        let dir = TempDir::new().unwrap();
        let web = dir.path().join("web");
        fs::create_dir_all(&web).unwrap();
        fs::write(
            web.join("package.json"),
            r#"{"scripts":{"start":"vite --port 4000"}}"#,
        )
        .unwrap();
        fs::write(
            web.join("vite.config.ts"),
            "export default { server: { port: 6173 } }",
        )
        .unwrap();
        fs::write(
            dir.path().join("heisenberg.toml"),
            "[spa]\nworking_dir = \"./web\"\noutput_dir = \"./web/dist\"\n",
        )
        .unwrap();

        let spa = crate::EmbeddedSpa::new("./web/dist", "");
        let (url, cmd, working_dir) = Heisenberg::discover_spa_config_in(dir.path(), &spa);
        // vite.config.ts wins over package.json script port
        assert_eq!(url, "http://localhost:6173");
        assert_eq!(cmd, vec!["npm", "run", "start"]);
        assert_eq!(working_dir, PathBuf::from("./web"));
    }

    #[test]
    fn omitted_output_dir_in_toml_matches_and_infers_dev_fields() {
        let dir = TempDir::new().unwrap();
        let web = dir.path().join("web");
        fs::create_dir_all(&web).unwrap();
        fs::write(
            web.join("package.json"),
            r#"{"scripts":{"dev":"vite --port 5199"}}"#,
        )
        .unwrap();
        fs::write(
            dir.path().join("heisenberg.toml"),
            "[spa]\nworking_dir = \"./web\"\n",
        )
        .unwrap();

        let spa = crate::EmbeddedSpa::new("./web/dist", "");
        let (url, cmd, working_dir) = Heisenberg::discover_spa_config_in(dir.path(), &spa);
        assert_eq!(url, "http://localhost:5199");
        assert_eq!(cmd, vec!["npm", "run", "dev"]);
        assert_eq!(working_dir, PathBuf::from("./web"));
    }

    #[test]
    fn ancestor_config_matches_by_identity_and_rebases_working_dir() {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join(".git")).unwrap();
        let ui = dir.path().join("ui");
        let backend = dir.path().join("crates/api");
        fs::create_dir_all(&ui).unwrap();
        fs::create_dir_all(&backend).unwrap();
        fs::write(
            ui.join("package.json"),
            r#"{"scripts":{"dev":"vite --port 5188"}}"#,
        )
        .unwrap();
        fs::write(
            dir.path().join("heisenberg.toml"),
            r#"
[[spa]]
name = "ui"
working_dir = "./ui"

[[spa]]
name = "admin"
working_dir = "./admin"
dev_server = "http://localhost:5189"
"#,
        )
        .unwrap();

        let spa = crate::EmbeddedSpa::with_config("../../ui/dist", Some("ui"), Some("../.."));
        let (url, cmd, working_dir) = Heisenberg::discover_spa_config_in(&backend, &spa);
        assert_eq!(url, "http://localhost:5188");
        assert_eq!(cmd, vec!["npm", "run", "dev"]);
        assert_eq!(working_dir, PathBuf::from("../../ui"));
    }

    #[test]
    fn config_dir_hint_matches_single_spa_from_nested_backend_without_git() {
        let dir = TempDir::new().unwrap();
        let ui = dir.path().join("ui");
        let api = dir.path().join("api");
        fs::create_dir_all(&ui).unwrap();
        fs::create_dir_all(&api).unwrap();
        fs::write(
            dir.path().join("heisenberg.toml"),
            "[spa]\nworking_dir = \"./ui\"\ndev_server = \"http://localhost:6060\"\n",
        )
        .unwrap();

        let spa = crate::EmbeddedSpa::with_config("../ui/dist", None, Some(".."));
        let (url, _, working_dir) = Heisenberg::discover_spa_config_in(&api, &spa);
        assert_eq!(url, "http://localhost:6060");
        assert_eq!(working_dir, PathBuf::from("../ui"));
    }

    #[test]
    fn missing_dev_command_in_toml_detects_pnpm_lockfile() {
        let dir = TempDir::new().unwrap();
        let web = dir.path().join("web");
        fs::create_dir_all(&web).unwrap();
        fs::write(web.join("package.json"), r#"{"scripts":{"dev":"vite"}}"#).unwrap();
        fs::write(web.join("pnpm-lock.yaml"), "").unwrap();
        fs::write(
            dir.path().join("heisenberg.toml"),
            "[spa]\nworking_dir = \"./web\"\noutput_dir = \"./web/dist\"\n",
        )
        .unwrap();

        let spa = crate::EmbeddedSpa::new("./web/dist", "");
        let (url, cmd, _) = Heisenberg::discover_spa_config_in(dir.path(), &spa);
        assert_eq!(url, "http://localhost:5173");
        assert_eq!(cmd, vec!["pnpm", "run", "dev"]);
    }

    #[test]
    fn explicit_dev_command_port_overrides_inferred_port_when_dev_server_omitted() {
        let dir = TempDir::new().unwrap();
        let web = dir.path().join("web");
        fs::create_dir_all(&web).unwrap();
        fs::write(
            web.join("package.json"),
            r#"{"scripts":{"dev":"vite --port 4000"}}"#,
        )
        .unwrap();
        fs::write(
            dir.path().join("heisenberg.toml"),
            "[spa]\nworking_dir = \"./web\"\noutput_dir = \"./web/dist\"\ndev_command = \"pnpm dev --port 7777\"\n",
        )
        .unwrap();

        let spa = crate::EmbeddedSpa::new("./web/dist", "");
        let (url, cmd, _) = Heisenberg::discover_spa_config_in(dir.path(), &spa);
        assert_eq!(url, "http://localhost:7777");
        assert_eq!(cmd, vec!["pnpm", "dev", "--port", "7777"]);
    }

    #[test]
    fn explicit_dev_command_without_port_falls_back_to_inferred_then_5173() {
        let dir = TempDir::new().unwrap();
        let web = dir.path().join("web");
        fs::create_dir_all(&web).unwrap();
        fs::write(
            web.join("package.json"),
            r#"{"scripts":{"dev":"vite --port 5180"}}"#,
        )
        .unwrap();
        fs::write(
            dir.path().join("heisenberg.toml"),
            "[spa]\nworking_dir = \"./web\"\noutput_dir = \"./web/dist\"\ndev_command = \"pnpm dev\"\n",
        )
        .unwrap();

        let spa = crate::EmbeddedSpa::new("./web/dist", "");
        let (url, cmd, _) = Heisenberg::discover_spa_config_in(dir.path(), &spa);
        assert_eq!(url, "http://localhost:5180");
        assert_eq!(cmd, vec!["pnpm", "dev"]);

        // Without package.json, falls back to 5173
        fs::remove_file(web.join("package.json")).unwrap();
        let (url, cmd, _) = Heisenberg::discover_spa_config_in(dir.path(), &spa);
        assert_eq!(url, "http://localhost:5173");
        assert_eq!(cmd, vec!["pnpm", "dev"]);
    }

    #[test]
    fn explicit_dev_server_keeps_url_and_infers_missing_dev_command() {
        let dir = TempDir::new().unwrap();
        let web = dir.path().join("web");
        fs::create_dir_all(&web).unwrap();
        fs::write(
            web.join("package.json"),
            r#"{"scripts":{"serve":"vite --port 4000"}}"#,
        )
        .unwrap();
        fs::write(
            dir.path().join("heisenberg.toml"),
            "[spa]\nworking_dir = \"./web\"\noutput_dir = \"./web/dist\"\ndev_server = \"http://localhost:9000\"\n",
        )
        .unwrap();

        let spa = crate::EmbeddedSpa::new("./web/dist", "");
        let (url, cmd, _) = Heisenberg::discover_spa_config_in(dir.path(), &spa);
        assert_eq!(url, "http://localhost:9000");
        assert_eq!(cmd, vec!["npm", "run", "serve"]);
    }

    #[test]
    fn matches_output_dir_with_or_without_leading_dot_slash() {
        let dir = TempDir::new().unwrap();
        fs::write(
            dir.path().join("heisenberg.toml"),
            "[spa]\nworking_dir = \"web\"\noutput_dir = \"web/dist\"\ndev_server = \"http://localhost:4567\"\n",
        )
        .unwrap();

        let spa = crate::EmbeddedSpa::new("./web/dist", "");
        let (url, _, working_dir) = Heisenberg::discover_spa_config_in(dir.path(), &spa);
        assert_eq!(url, "http://localhost:4567");
        assert_eq!(working_dir, PathBuf::from("web"));
    }

    #[test]
    fn matches_correct_entry_in_multi_spa_toml() {
        let dir = TempDir::new().unwrap();
        let admin = dir.path().join("admin");
        fs::create_dir_all(&admin).unwrap();
        fs::write(
            admin.join("package.json"),
            r#"{"scripts":{"dev":"vite --port 5174"}}"#,
        )
        .unwrap();
        fs::write(
            dir.path().join("heisenberg.toml"),
            r#"
[[spa]]
name = "app"
working_dir = "./app"
output_dir = "./app/dist"
dev_server = "http://localhost:5173"

[[spa]]
name = "admin"
working_dir = "./admin"
output_dir = "./admin/dist"
"#,
        )
        .unwrap();

        let spa = crate::EmbeddedSpa::new("./admin/dist", "");
        let (url, cmd, working_dir) = Heisenberg::discover_spa_config_in(dir.path(), &spa);
        assert_eq!(url, "http://localhost:5174");
        assert_eq!(cmd, vec!["npm", "run", "dev"]);
        assert_eq!(working_dir, PathBuf::from("./admin"));
    }

    #[test]
    fn malformed_toml_falls_back_to_directory_inference() {
        let dir = TempDir::new().unwrap();
        let web = dir.path().join("web");
        fs::create_dir_all(web.join("dist")).unwrap();
        fs::write(
            web.join("package.json"),
            r#"{"scripts":{"dev":"vite --port 4444"}}"#,
        )
        .unwrap();
        fs::write(dir.path().join("heisenberg.toml"), "[spa").unwrap();

        let spa = crate::EmbeddedSpa::new("./web/dist", "");
        let (url, cmd, _) = Heisenberg::discover_spa_config_in(dir.path(), &spa);
        assert_eq!(url, "http://localhost:4444");
        assert_eq!(cmd, vec!["npm", "run", "dev"]);
    }

    #[test]
    fn route_validation_and_builder_setters() {
        let valid = Heisenberg::new()
            .mode_override(Mode::Embed)
            .route("/*", crate::EmbeddedSpa::new("./dist", ""))
            .open_browser(true)
            .fallback_file("app.html")
            .pattern("/app/*")
            .build();
        assert_eq!(valid.mode(), Mode::Embed);
        assert!(valid.validate().is_ok());
        assert_eq!(valid.routes()[0].pattern, "/app/*");
        assert!(valid.routes()[0].open_browser);
        assert_eq!(valid.routes()[0].fallback_file.as_deref(), Some("app.html"));

        // Duplicate route pattern
        let dup = Heisenberg::new()
            .route("/*", crate::EmbeddedSpa::new("./a", ""))
            .route("/*", crate::EmbeddedSpa::new("./b", ""))
            .build();
        let err = dup.validate().unwrap_err().to_string();
        assert!(err.contains("Duplicate route pattern"), "{err}");
        assert!(err.contains(".route()"), "{err}");

        // Empty pattern
        let empty_pat = Heisenberg::new()
            .route("", crate::EmbeddedSpa::new("./dist", ""))
            .build();
        assert!(empty_pat.validate().is_err());

        // Empty dev_command
        let empty_cmd = Heisenberg::new()
            .route("/*", crate::EmbeddedSpa::new("./dist", ""))
            .dev_command(Vec::<String>::new())
            .build();
        assert!(empty_cmd.validate().is_err());

        // Empty dev_proxy_url
        let empty_url = Heisenberg::new()
            .route("/*", crate::EmbeddedSpa::new("./dist", ""))
            .dev_server("")
            .build();
        assert!(empty_url.validate().is_err());

        // Invalid dev_proxy_url scheme
        let bad_scheme = Heisenberg::new()
            .route("/*", crate::EmbeddedSpa::new("./dist", ""))
            .dev_server("ftp://localhost:5173")
            .build();
        assert!(bad_scheme.validate().is_err());
    }

    #[test]
    fn split_command_line_handles_escapes_and_quotes() {
        assert_eq!(
            split_command_line(r#"vite --root my\ web\ dir --flag "a\\b\c""#),
            vec!["vite", "--root", "my web dir", "--flag", r#"a\b\c"#]
        );
        assert_eq!(
            split_command_line(r#"cmd 'single \ literal' plain"#),
            vec!["cmd", r#"single \ literal"#, "plain"]
        );
    }
}
