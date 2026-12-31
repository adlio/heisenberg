//! Frontend process management

use crate::core::config::GlobalSettings;
use crate::error::HeisenbergError;
use crate::services::health::HealthChecker;
use crate::utils::{
    command as create_command, kill_process_tree, open_browser, shell_command, PackageManager,
};
use std::collections::HashMap;
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
#[cfg(feature = "logging")]
use tracing::{info, warn};

/// Process manager for frontend dev servers
pub struct ProcessManager {
    processes: Arc<Mutex<HashMap<String, ProcessHandle>>>,
    startup_timeout: Duration,
    health_check_interval: Duration,
}

/// Handle for a managed process
struct ProcessHandle {
    child: Child,
    startup_time: Instant,
}

/// Split leading `KEY=VALUE` environment variable assignments from a command slice.
fn split_env_prefix(command: &[String]) -> (Vec<(&str, &str)>, &[String]) {
    let mut envs = Vec::new();
    let mut idx = 0;
    while let Some(token) = command.get(idx) {
        if let Some((key, val)) = token.split_once('=') {
            let valid_key = !key.is_empty()
                && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                && !key.as_bytes()[0].is_ascii_digit();
            if valid_key {
                envs.push((key, val));
                idx += 1;
                continue;
            }
        }
        break;
    }
    (envs, &command[idx..])
}

fn spawn_command(
    program: &str,
    args: &[String],
    envs: &[(&str, &str)],
    working_dir: &std::path::Path,
) -> std::io::Result<Child> {
    let mut cmd = create_command(program);
    cmd.args(args)
        .envs(envs.iter().copied())
        .current_dir(working_dir)
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    match cmd.spawn() {
        Ok(child) => Ok(child),
        // pnpm 10+ ships a shebang-less sh shim on Unix which returns ENOEXEC (8)
        // when invoked directly via execve/posix_spawn. Fall back to `sh -c 'exec "$@"'`.
        #[cfg(unix)]
        Err(err) if err.raw_os_error() == Some(8) => {
            let mut sh = std::process::Command::new("sh");
            sh.args(["-c", r#"exec "$@""#, "--"])
                .arg(program)
                .args(args)
                .envs(envs.iter().copied())
                .current_dir(working_dir)
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit());
            sh.spawn()
        }
        Err(err) => Err(err),
    }
}

impl ProcessManager {
    /// Create a new process manager
    pub fn new() -> Self {
        Self::with_settings(&GlobalSettings::default())
    }

    /// Create a process manager using the configured startup timeout and check interval
    pub fn with_settings(settings: &GlobalSettings) -> Self {
        Self {
            processes: Arc::new(Mutex::new(HashMap::new())),
            startup_timeout: settings.process_startup_timeout,
            health_check_interval: settings.health_check_interval,
        }
    }

    /// Check if a process was started for this ID, even if it has since exited
    #[cfg(feature = "axum")]
    pub(crate) fn has_started(&self, route_id: &str) -> bool {
        self.processes.lock().unwrap().contains_key(route_id)
    }

    /// Ensure dependencies are installed (checks for node_modules)
    fn ensure_dependencies_installed(
        working_dir: &std::path::Path,
        command: &[String],
    ) -> Result<(), HeisenbergError> {
        let node_modules = working_dir.join("node_modules");
        let package_json = working_dir.join("package.json");

        // If node_modules exists, assume dependencies are installed
        if node_modules.exists() {
            return Ok(());
        }

        // If no package.json, nothing to install
        if !package_json.exists() {
            return Ok(());
        }

        let explicit = command.join(" ");
        let pm = PackageManager::detect(working_dir, Some(&explicit));
        let install_cmd = pm.install_command();

        #[cfg(feature = "logging")]
        info!(
            working_dir = %working_dir.display(),
            command = %install_cmd,
            "Dependencies not found, installing..."
        );

        println!(
            "📦 Installing dependencies with `{}` in {}...",
            install_cmd,
            working_dir.display()
        );
        println!("   This may take a minute on first run...");

        let output = shell_command(&install_cmd)
            .current_dir(working_dir)
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .output()
            .map_err(|e| {
                HeisenbergError::process(
                    format!("Failed to run {}: {}", install_cmd, e),
                    format!(
                        "• Ensure {} is installed and in PATH\n• Check if package.json is valid\n• Try running '{}' manually in the web directory",
                        pm.program(),
                        install_cmd
                    ),
                )
            })?;

        if !output.status.success() {
            return Err(HeisenbergError::process(
                format!("{} failed - see output above for details", install_cmd),
                format!(
                    "• Check package.json for errors\n• Ensure your package registry is accessible\n• Run '{}' manually to see full error details",
                    install_cmd
                ),
            ));
        }

        println!("✅ Dependencies installed successfully");

        Ok(())
    }

    fn take_exited_status(&self, route_id: &str) -> Option<std::process::ExitStatus> {
        let mut processes = self.processes.lock().unwrap();
        let exited = processes
            .get_mut(route_id)
            .and_then(|handle| handle.child.try_wait().ok().flatten());
        if exited.is_some() {
            processes.remove(route_id);
        }
        exited
    }

    /// Start a frontend dev server process
    pub async fn start_process(
        &self,
        route_id: &str,
        command: &[String],
        working_dir: &std::path::Path,
        dev_server_url: &str,
        open_browser_flag: bool,
    ) -> Result<(), HeisenbergError> {
        // Check if autostart is disabled (e.g., when cargo-heisenberg is managing it)
        if std::env::var("HEISENBERG_AUTOSTART_ORIGIN").as_deref() == Ok("false") {
            #[cfg(feature = "logging")]
            info!("Autostart disabled via HEISENBERG_AUTOSTART_ORIGIN=false");
            println!(
                "🔗 Connecting to externally managed dev server: {}",
                dev_server_url
            );
            return Ok(());
        }

        #[cfg(feature = "logging")]
        info!(
            command = ?command,
            working_dir = %working_dir.display(),
            dev_server_url = %dev_server_url,
            open_browser = open_browser_flag,
            "Starting frontend dev server process"
        );

        let (envs, rest) = split_env_prefix(command);
        if rest.is_empty() {
            return Err(HeisenbergError::process(
                "Empty command provided",
                "• Specify a dev command like ['npm', 'run', 'dev']\n• Check your package.json scripts section\n• Use .dev_command() to set a custom command"
            ));
        }

        // Print what we're doing
        println!(
            "🔧 Starting dev server: {} (in {})",
            command.join(" "),
            working_dir.display()
        );
        println!("   Proxying to: {}", dev_server_url);

        // Check and install dependencies if needed
        Self::ensure_dependencies_installed(working_dir, command)?;

        let health_checker = HealthChecker::new(dev_server_url.to_string())
            .with_poll_interval(self.health_check_interval);
        let was_already_healthy = health_checker.is_healthy().await;
        if was_already_healthy {
            #[cfg(feature = "logging")]
            warn!(
                dev_server_url = %dev_server_url,
                "A server is already responding at the dev server URL before startup"
            );
            eprintln!(
                "⚠️  A server is already responding at {} before starting the dev server.",
                dev_server_url
            );
        }

        let child = spawn_command(&rest[0], &rest[1..], &envs, working_dir).map_err(|e| {
            HeisenbergError::process(
                format!("Failed to start process '{}': {}", command.join(" "), e),
                "• Ensure the command exists (npm, pnpm, yarn, bun)\n• Check if package.json exists in the working directory\n• Verify the working directory path is correct\n• Try running the command manually to test it"
            )
        })?;

        let handle = ProcessHandle {
            child,
            startup_time: Instant::now(),
        };

        self.processes
            .lock()
            .unwrap()
            .insert(route_id.to_string(), handle);

        // Wait for the dev server to become healthy, failing immediately if the child exits
        let start = Instant::now();
        if was_already_healthy {
            // Give an immediately-crashing child (e.g. port already in use) a moment to exit
            // before accepting the pre-existing server as healthy.
            tokio::time::sleep(self.startup_timeout.min(Duration::from_millis(50))).await;
        }

        let mut healthy = false;
        loop {
            if let Some(status) = self.take_exited_status(route_id) {
                let extra = if was_already_healthy {
                    format!(
                        "\n• Another process is already listening at {}",
                        dev_server_url
                    )
                } else {
                    String::new()
                };
                return Err(HeisenbergError::process(
                    format!(
                        "Dev server '{}' exited before becoming healthy ({})",
                        command.join(" "),
                        status
                    ),
                    format!(
                        "• Check the dev server output above for errors\n• Try running '{}' manually in {}{}",
                        command.join(" "),
                        working_dir.display(),
                        extra
                    ),
                ));
            }

            if health_checker.is_healthy().await {
                healthy = true;
                break;
            }

            let elapsed = start.elapsed();
            if elapsed >= self.startup_timeout {
                break;
            }

            let remaining = self.startup_timeout.saturating_sub(elapsed);
            tokio::time::sleep(self.health_check_interval.min(remaining)).await;
        }

        if !healthy {
            if let Some(status) = self.take_exited_status(route_id) {
                return Err(HeisenbergError::process(
                    format!(
                        "Dev server '{}' exited before becoming healthy ({})",
                        command.join(" "),
                        status
                    ),
                    format!(
                        "• Check the dev server output above for errors\n• Try running '{}' manually in {}",
                        command.join(" "),
                        working_dir.display()
                    ),
                ));
            }
            let _ = self.stop_process(route_id);
            return Err(HeisenbergError::health_check(
                format!(
                    "Dev server at {} did not start within {:?}",
                    dev_server_url, self.startup_timeout
                ),
                format!(
                    "• Check if the dev server process is listening on {}\n• Look for error messages in the terminal output above\n• Try running '{}' manually in {}\n• Some servers need more time - consider increasing process_startup_timeout",
                    dev_server_url,
                    command.join(" "),
                    working_dir.display()
                ),
            ));
        }

        #[cfg(feature = "logging")]
        info!(
            route_id = %route_id,
            dev_server_url = %dev_server_url,
            "Frontend dev server is healthy and ready"
        );

        // Open browser if requested
        if open_browser_flag {
            if let Err(e) = open_browser(dev_server_url).await {
                #[cfg(feature = "logging")]
                warn!(error = %e, "Failed to open browser");
                #[cfg(not(feature = "logging"))]
                eprintln!("Warning: Failed to open browser: {}", e);
            }
        }

        Ok(())
    }

    /// Check if a process is running
    pub fn is_process_running(&self, route_id: &str) -> bool {
        let mut processes = self.processes.lock().unwrap();

        if let Some(handle) = processes.get_mut(route_id) {
            // Check if process is still alive
            match handle.child.try_wait() {
                Ok(Some(_)) => {
                    // Process has exited, remove it
                    processes.remove(route_id);
                    false
                }
                Ok(None) => {
                    // Process is still running
                    true
                }
                Err(_) => {
                    // Error checking status, assume dead
                    processes.remove(route_id);
                    false
                }
            }
        } else {
            false
        }
    }

    /// Stop a specific process
    pub fn stop_process(&self, route_id: &str) -> Result<(), HeisenbergError> {
        let mut processes = self.processes.lock().unwrap();

        if let Some(mut handle) = processes.remove(route_id) {
            kill_process_tree(&mut handle.child);
        }

        Ok(())
    }

    /// Stop all managed processes
    pub fn stop_all_processes(&self) -> Result<(), HeisenbergError> {
        let mut processes = self.processes.lock().unwrap();

        for (_, mut handle) in processes.drain() {
            kill_process_tree(&mut handle.child);
        }

        Ok(())
    }

    /// Get process uptime
    pub fn get_process_uptime(&self, route_id: &str) -> Option<Duration> {
        let processes = self.processes.lock().unwrap();

        processes
            .get(route_id)
            .map(|handle| handle.startup_time.elapsed())
    }
}

impl Default for ProcessManager {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ProcessManager {
    fn drop(&mut self) {
        let _ = self.stop_all_processes();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_split_env_prefix() {
        let cmd: Vec<String> = ["PORT=4000", "NODE_ENV=development", "vite", "--host"]
            .into_iter()
            .map(String::from)
            .collect();
        let (envs, rest) = split_env_prefix(&cmd);
        assert_eq!(envs, vec![("PORT", "4000"), ("NODE_ENV", "development")]);
        assert_eq!(rest, &["vite".to_string(), "--host".to_string()]);

        // Non-env tokens stop splitting
        let plain: Vec<String> = ["vite", "--port=4000"]
            .into_iter()
            .map(String::from)
            .collect();
        let (envs, rest) = split_env_prefix(&plain);
        assert!(envs.is_empty());
        assert_eq!(rest, &["vite".to_string(), "--port=4000".to_string()]);
    }

    #[test]
    fn test_process_manager_default_and_unknown_routes() {
        let pm = ProcessManager::default();
        assert!(!pm.is_process_running("missing"));
        assert!(pm.get_process_uptime("missing").is_none());
        assert!(pm.stop_process("missing").is_ok());
        assert!(pm.stop_all_processes().is_ok());
    }

    #[tokio::test]
    async fn test_start_process_rejects_empty_and_missing_binary() {
        let dir = tempfile::tempdir().unwrap();
        let pm = ProcessManager::new();

        // Completely empty command
        let err = pm
            .start_process("empty", &[], dir.path(), "http://127.0.0.1:9", false)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Empty command"), "{err}");

        // Env-only command with no executable
        let err = pm
            .start_process(
                "env-only",
                &["PORT=4000".to_string()],
                dir.path(),
                "http://127.0.0.1:9",
                false,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Empty command"), "{err}");

        // Nonexistent executable
        let err = pm
            .start_process(
                "bad-bin",
                &["heisenberg-nonexistent-binary-xyz".to_string()],
                dir.path(),
                "http://127.0.0.1:9",
                false,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Failed to start process"), "{err}");
    }

    #[test]
    fn test_ensure_dependencies_installed_cases() {
        let dir = tempfile::tempdir().unwrap();

        // No package.json -> no-op
        ProcessManager::ensure_dependencies_installed(dir.path(), &[]).unwrap();

        // Existing node_modules -> no-op even with invalid package.json
        std::fs::create_dir(dir.path().join("node_modules")).unwrap();
        std::fs::write(dir.path().join("package.json"), "{not-json").unwrap();
        ProcessManager::ensure_dependencies_installed(dir.path(), &[]).unwrap();

        // Missing node_modules + invalid package.json -> install fails cleanly
        std::fs::remove_dir(dir.path().join("node_modules")).unwrap();
        let err = ProcessManager::ensure_dependencies_installed(dir.path(), &[]).unwrap_err();
        assert!(err.to_string().contains("npm install failed"), "{err}");

        // Missing node_modules + valid empty package.json -> succeeds
        std::fs::write(dir.path().join("package.json"), "{}").unwrap();
        ProcessManager::ensure_dependencies_installed(dir.path(), &[]).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn test_spawn_command_enoexec_fallback_for_shebangless_script() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("no-shebang-shim");
        std::fs::write(&script, "echo ran > ran.txt\n").unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let mut child = spawn_command(script.to_str().unwrap(), &[], &[], dir.path()).unwrap();
        let status = child.wait().unwrap();
        assert!(status.success());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("ran.txt"))
                .unwrap()
                .trim(),
            "ran"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_start_process_timeout_kills_child_and_errors() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let unused_port = listener.local_addr().unwrap().port();
        drop(listener);

        let dir = tempfile::tempdir().unwrap();
        let pm = ProcessManager::with_settings(&GlobalSettings {
            health_check_interval: Duration::from_millis(30),
            proxy_timeout: Duration::from_secs(1),
            process_startup_timeout: Duration::from_millis(120),
        });

        let err = pm
            .start_process(
                "slow",
                &["sleep".to_string(), "60".to_string()],
                dir.path(),
                &format!("http://127.0.0.1:{unused_port}"),
                false,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("did not start"), "{err}");
        assert!(!pm.is_process_running("slow"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_start_process_lifecycle_env_uptime_and_stop() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 512];
                    let _ = sock.read(&mut buf).await;
                    let _ = sock
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                        .await;
                });
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let pm = ProcessManager::with_settings(&GlobalSettings {
            health_check_interval: Duration::from_millis(25),
            proxy_timeout: Duration::from_secs(2),
            process_startup_timeout: Duration::from_secs(3),
        });

        pm.start_process(
            "web",
            &[
                "HEISENBERG_TEST_VAR=ok_value".to_string(),
                "sh".to_string(),
                "-c".to_string(),
                "printf '%s' \"$HEISENBERG_TEST_VAR\" > env.txt; exec sleep 60".to_string(),
            ],
            dir.path(),
            &format!("http://{addr}"),
            false,
        )
        .await
        .unwrap();

        assert!(pm.is_process_running("web"));
        assert!(pm.get_process_uptime("web").is_some());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("env.txt")).unwrap(),
            "ok_value"
        );

        pm.stop_process("web").unwrap();
        assert!(!pm.is_process_running("web"));
        assert!(pm.get_process_uptime("web").is_none());

        server.abort();
    }
}
