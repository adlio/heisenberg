//! Frontend process management

use crate::core::config::GlobalSettings;
use crate::error::HeisenbergError;
use crate::services::health::HealthChecker;
use crate::utils::{command as create_command, kill_process_tree, open_browser};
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
    fn ensure_dependencies_installed(working_dir: &std::path::Path) -> Result<(), HeisenbergError> {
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

        #[cfg(feature = "logging")]
        info!(
            working_dir = %working_dir.display(),
            "Dependencies not found, running npm install..."
        );

        println!("📦 Installing dependencies in {}...", working_dir.display());
        println!("   This may take a minute on first run...");

        let output = create_command("npm")
            .arg("install")
            .current_dir(working_dir)
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .output()
            .map_err(|e| {
                HeisenbergError::process(
                    format!("Failed to run npm install: {}", e),
                    "• Ensure npm is installed and in PATH\n• Check if package.json is valid\n• Try running 'npm install' manually in the web directory"
                )
            })?;

        if !output.status.success() {
            return Err(HeisenbergError::process(
                "npm install failed - see output above for details".to_string(),
                "• Check package.json for errors\n• Ensure npm registry is accessible\n• Try deleting package-lock.json and node_modules, then retry\n• Run 'npm install' manually to see full error details"
            ));
        }

        println!("✅ Dependencies installed successfully");

        Ok(())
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

        if command.is_empty() {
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
        Self::ensure_dependencies_installed(working_dir)?;

        let mut cmd = create_command(&command[0]);
        cmd.args(&command[1..])
            .current_dir(working_dir)
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());

        let child = cmd.spawn().map_err(|e| {
            HeisenbergError::process(
                format!("Failed to start process '{}': {}", command.join(" "), e),
                "• Ensure the command exists (npm, yarn, pnpm)\n• Check if package.json exists in the working directory\n• Verify the working directory path is correct\n• Try running the command manually to test it"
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

        // Wait for the dev server to become healthy
        let health_checker = HealthChecker::new(dev_server_url.to_string())
            .with_poll_interval(self.health_check_interval);
        health_checker
            .wait_for_healthy(self.startup_timeout)
            .await?;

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
