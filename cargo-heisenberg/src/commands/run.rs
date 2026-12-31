use anyhow::{Context, Result};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use heisenberg::config::SpaConfig;
use heisenberg::utils::{kill_process_tree, shell_command, PackageManager};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout},
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
    Frame, Terminal,
};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use super::infer;

enum LogSource {
    Frontend(usize, String), // (spa_index, line)
    Backend(String),
}

enum PlainEvent {
    FrontendClosed(usize, String),
    BackendClosed,
    Shutdown,
}

/// Restores terminal state on drop even when exiting early due to an error.
struct TerminalGuard {
    active: bool,
}

impl TerminalGuard {
    fn enter() -> Result<Self> {
        crossterm::terminal::enable_raw_mode()?;
        let mut stdout = std::io::stdout();
        if let Err(err) = crossterm::execute!(stdout, crossterm::terminal::EnterAlternateScreen) {
            let _ = crossterm::terminal::disable_raw_mode();
            return Err(err.into());
        }
        Ok(Self { active: true })
    }

    fn restore(&mut self) -> Result<()> {
        if self.active {
            self.active = false;
            crossterm::terminal::disable_raw_mode()?;
            crossterm::execute!(std::io::stdout(), crossterm::terminal::LeaveAlternateScreen)?;
        }
        Ok(())
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            let _ = crossterm::terminal::disable_raw_mode();
            let _ =
                crossterm::execute!(std::io::stdout(), crossterm::terminal::LeaveAlternateScreen);
        }
    }
}

/// Format a SPA working directory for display without producing `././web`.
fn display_working_dir(base_dir: &Path, working_dir: &Path) -> String {
    if base_dir == Path::new(".") {
        working_dir.display().to_string()
    } else {
        base_dir.join(working_dir).display().to_string()
    }
}

/// Resolve the full shell command for starting a frontend dev server,
/// prepending `<pm> install &&` when `node_modules` is missing or stale.
fn resolve_dev_command(spa: &SpaConfig, working_dir: &Path) -> String {
    let dev_cmd = spa.dev_command.clone().unwrap_or_else(|| {
        heisenberg::utils::infer_from_working_dir(working_dir)
            .map(|inferred| inferred.dev_command.join(" "))
            .unwrap_or_else(|_| PackageManager::detect(working_dir, None).run_script_command("dev"))
    });

    let node_modules = working_dir.join("node_modules");
    let package_json = working_dir.join("package.json");
    if check_needs_install(&node_modules, &package_json) {
        let pm = PackageManager::detect(working_dir, Some(&dev_cmd));
        format!("{} && {}", pm.install_command(), dev_cmd)
    } else {
        dev_cmd
    }
}

/// State and rendering/input logic for the split-pane TUI.
struct TuiState {
    frontend_titles: Vec<String>,
    frontend_logs: Vec<Vec<String>>,
    backend_logs: Vec<String>,
    frontend_exited: Vec<bool>,
    backend_exited: bool,
    scroll_offset: usize,
    last_visible_height: usize,
}

impl TuiState {
    fn new(frontend_titles: Vec<String>) -> Self {
        let num_frontends = frontend_titles.len();
        Self {
            frontend_titles,
            frontend_logs: (0..num_frontends).map(|_| Vec::new()).collect(),
            backend_logs: Vec::new(),
            frontend_exited: vec![false; num_frontends],
            backend_exited: false,
            scroll_offset: 0,
            last_visible_height: 0,
        }
    }

    fn max_scroll(&self) -> usize {
        self.backend_logs
            .len()
            .saturating_sub(self.last_visible_height)
    }

    /// Handle a key event; returns `true` when the user requested exit.
    fn handle_key(&mut self, key: KeyEvent) -> bool {
        // Windows also reports key releases
        if key.kind == KeyEventKind::Release {
            return false;
        }
        let max_scroll = self.max_scroll();
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => return true,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return true,
            KeyCode::Up => {
                self.scroll_offset = self.scroll_offset.saturating_add(1).min(max_scroll);
            }
            KeyCode::Down => {
                self.scroll_offset = self.scroll_offset.saturating_sub(1);
            }
            KeyCode::PageUp => {
                self.scroll_offset = self.scroll_offset.saturating_add(10).min(max_scroll);
            }
            KeyCode::PageDown => {
                self.scroll_offset = self.scroll_offset.saturating_sub(10);
            }
            KeyCode::Home => {
                self.scroll_offset = max_scroll;
            }
            KeyCode::End => {
                self.scroll_offset = 0;
            }
            _ => {}
        }
        false
    }

    fn draw(&mut self, f: &mut Frame) {
        let num_frontends = self.frontend_logs.len();

        // Create constraints: N frontends + 1 backend + 1 help line
        let mut constraints = Vec::with_capacity(num_frontends + 2);
        let pane_height = 100 / (num_frontends + 1);
        for _ in 0..num_frontends {
            constraints.push(Constraint::Percentage(pane_height as u16));
        }
        constraints.push(Constraint::Percentage(pane_height as u16));
        constraints.push(Constraint::Length(1));

        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints(constraints)
            .split(f.area());

        // Render frontend panes
        for (idx, logs) in self.frontend_logs.iter().enumerate() {
            let fe_text: Vec<Line> = logs
                .iter()
                .rev()
                .take((chunks[idx].height as usize).saturating_sub(2))
                .rev()
                .map(|l| Line::from(Span::raw(l.clone())))
                .collect();

            let title = format!("Frontend {} ({})", idx + 1, self.frontend_titles[idx]);
            let fe_block = Block::default()
                .title(title)
                .borders(Borders::ALL)
                .style(Style::default().fg(Color::Cyan));

            f.render_widget(Paragraph::new(fe_text).block(fe_block), chunks[idx]);
        }

        // Render backend pane with scrolling
        let visible_height = (chunks[num_frontends].height as usize).saturating_sub(2);
        self.last_visible_height = visible_height;
        let total_lines = self.backend_logs.len();
        let max_scroll = total_lines.saturating_sub(visible_height);
        self.scroll_offset = self.scroll_offset.min(max_scroll);

        let end_idx = total_lines.saturating_sub(self.scroll_offset);
        let start_idx = end_idx.saturating_sub(visible_height);

        let be_text: Vec<Line> = self.backend_logs[start_idx..end_idx]
            .iter()
            .map(|l| Line::from(Span::raw(l.clone())))
            .collect();

        let scroll_indicator = if self.scroll_offset > 0 {
            format!(" (↑{} lines)", self.scroll_offset)
        } else {
            String::new()
        };

        let be_block = Block::default()
            .title(format!("Backend (cargo){}", scroll_indicator))
            .borders(Borders::ALL)
            .style(Style::default().fg(Color::Green));

        f.render_widget(
            Paragraph::new(be_text).block(be_block),
            chunks[num_frontends],
        );

        // Render help line
        let any_exited = self.frontend_exited.iter().any(|&e| e) || self.backend_exited;
        let help_text = if any_exited {
            "⚠️  Process exited - Press 'q' or Ctrl+C to exit | ↑/↓ to scroll"
        } else {
            "Press 'q' or Ctrl+C to exit | ↑/↓ or PgUp/PgDn to scroll backend logs"
        };
        let help = Paragraph::new(help_text).style(Style::default().fg(if any_exited {
            Color::Yellow
        } else {
            Color::DarkGray
        }));
        f.render_widget(help, chunks[num_frontends + 1]);
    }
}

/// Parsed run command arguments.
#[derive(Debug, Clone, PartialEq)]
pub struct RunArgs {
    /// Whether to run in plain mode (no TUI)
    pub no_tui: bool,
    /// Arguments to pass to cargo run
    pub cargo_args: Vec<String>,
}

impl RunArgs {
    /// Parse cargo arguments, extracting --no-tui flag.
    pub fn parse(cargo_args: Vec<String>) -> Self {
        // Arguments after `--` belong to the user's program
        let own_args = cargo_args
            .iter()
            .position(|arg| arg == "--")
            .unwrap_or(cargo_args.len());
        let is_flag = |(i, arg): (usize, &String)| i < own_args && arg == "--no-tui";

        let no_tui = cargo_args.iter().enumerate().any(is_flag);
        let cargo_args: Vec<String> = cargo_args
            .iter()
            .enumerate()
            .filter(|&item| !is_flag(item))
            .map(|(_, arg)| arg.clone())
            .collect();

        Self { no_tui, cargo_args }
    }
}

/// Run the dev server command in the current directory.
pub fn run(cargo_args: Vec<String>) -> Result<()> {
    run_in_dir(Path::new("."), cargo_args)
}

/// Run the dev server command in the specified directory.
pub fn run_in_dir(base_dir: &Path, cargo_args: Vec<String>) -> Result<()> {
    let args = RunArgs::parse(cargo_args);

    // Load the config, or infer it from the project structure
    let spas = match infer::load_config(base_dir)? {
        Some(spas) => spas,
        None => vec![infer_spa_config(base_dir)?],
    };

    // Start all frontend dev servers
    let mut frontends: Vec<(usize, Child, String)> = Vec::new();
    for (idx, spa) in spas.iter().enumerate() {
        let working_dir = base_dir.join(&spa.working_dir);
        let full_cmd = resolve_dev_command(spa, &working_dir);

        let frontend = match shell_command(&full_cmd)
            .current_dir(&working_dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("Failed to start frontend {} at {:?}", idx, working_dir))
        {
            Ok(child) => child,
            Err(err) => {
                for (_, mut child, _) in frontends {
                    kill_process_tree(&mut child);
                }
                return Err(err);
            }
        };

        frontends.push((
            idx,
            frontend,
            display_working_dir(base_dir, &spa.working_dir),
        ));
    }

    // Start backend with env vars for proxy mode
    let backend = match Command::new("cargo")
        .arg("run")
        .args(&args.cargo_args)
        .current_dir(base_dir)
        .env("HEISENBERG_MODE", "proxy")
        .env("HEISENBERG_AUTOSTART_ORIGIN", "false")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Failed to start backend")
    {
        Ok(child) => child,
        Err(err) => {
            for (_, mut child, _) in frontends {
                kill_process_tree(&mut child);
            }
            return Err(err);
        }
    };

    // Run TUI or plain mode
    if args.no_tui {
        run_plain(frontends, backend)?;
    } else {
        run_tui(frontends, backend)?;
    }

    Ok(())
}

/// Check if dependency installation is needed based on `package.json` and `node_modules`.
fn check_needs_install(node_modules: &Path, package_json: &Path) -> bool {
    if !package_json.exists() {
        return false;
    }

    if !node_modules.exists() {
        return true;
    }

    // Check if package.json is newer than node_modules
    if let (Ok(pkg_meta), Ok(nm_meta)) = (
        std::fs::metadata(package_json),
        std::fs::metadata(node_modules),
    ) {
        if let (Ok(pkg_time), Ok(nm_time)) = (pkg_meta.modified(), nm_meta.modified()) {
            return pkg_time > nm_time;
        }
    }

    false
}

fn wait_briefly_for_exit(child: &mut Child) -> Option<ExitStatus> {
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            _ => return None,
        }
    }
}

fn run_plain(frontends: Vec<(usize, Child, String)>, backend: Child) -> Result<()> {
    let (shutdown_tx, shutdown_rx) = mpsc::channel();
    let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();

    let signal_thread = thread::spawn(move || {
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            rt.block_on(async move {
                tokio::select! {
                    _ = heisenberg::shutdown_signal() => {
                        let _ = shutdown_tx.send(());
                    }
                    _ = cancel_rx => {}
                }
            });
        }
    });

    let result = run_plain_with_shutdown(frontends, backend, shutdown_rx);
    let _ = cancel_tx.send(());
    let _ = signal_thread.join();
    result
}

fn run_plain_with_shutdown(
    mut frontends: Vec<(usize, Child, String)>,
    mut backend: Child,
    shutdown_rx: mpsc::Receiver<()>,
) -> Result<()> {
    use std::io::Write;

    println!("🚀 Running in plain mode (logs to stdout/stderr)");
    println!("   Press Ctrl+C to exit\n");

    let (tx, rx) = mpsc::channel();

    // Forward shutdown notification onto the main event channel
    let tx_shutdown = tx.clone();
    thread::spawn(move || {
        if shutdown_rx.recv().is_ok() {
            let _ = tx_shutdown.send(PlainEvent::Shutdown);
        }
    });

    // Spawn threads to forward output and detect stream closure
    for (idx, child, path) in frontends.iter_mut() {
        let idx = *idx;
        let path = path.clone();
        let tx_clone = tx.clone();

        if let Some(stdout) = child.stdout.take() {
            thread::spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines().map_while(Result::ok) {
                    println!("[Frontend {}] {}", idx + 1, line);
                    std::io::stdout().flush().ok();
                }
                let _ = tx_clone.send(PlainEvent::FrontendClosed(idx, path));
            });
        }

        if let Some(stderr) = child.stderr.take() {
            thread::spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    eprintln!("[Frontend {}] {}", idx + 1, line);
                    std::io::stderr().flush().ok();
                }
            });
        }
    }

    let tx_be = tx.clone();
    if let Some(stdout) = backend.stdout.take() {
        thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                println!("[Backend] {}", line);
                std::io::stdout().flush().ok();
            }
            let _ = tx_be.send(PlainEvent::BackendClosed);
        });
    }

    if let Some(stderr) = backend.stderr.take() {
        thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                eprintln!("[Backend] {}", line);
                std::io::stderr().flush().ok();
            }
        });
    }

    // Wait for shutdown signal or any child exiting
    let exit_failure: Option<String> = loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(PlainEvent::Shutdown) => {
                eprintln!("\n🛑 Shutting down...");
                break None;
            }
            Ok(PlainEvent::FrontendClosed(idx, path)) => {
                let status = frontends
                    .iter_mut()
                    .find(|(i, _, _)| *i == idx)
                    .and_then(|(_, child, _)| wait_briefly_for_exit(child));
                let label = format!("Frontend {} ({})", idx + 1, path);
                eprintln!("\n⚠️  {} exited", label);
                break status
                    .filter(|s| !s.success())
                    .map(|s| format!("{} exited with status: {}", label, s));
            }
            Ok(PlainEvent::BackendClosed) => {
                let status = wait_briefly_for_exit(&mut backend);
                eprintln!("\n⚠️  Backend exited");
                break status
                    .filter(|s| !s.success())
                    .map(|s| format!("Backend exited with status: {}", s));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let mut exited = None;
                for (idx, child, path) in frontends.iter_mut() {
                    if let Ok(Some(status)) = child.try_wait() {
                        let label = format!("Frontend {} ({})", *idx + 1, path);
                        eprintln!("\n⚠️  {} exited ({})", label, status);
                        exited = Some(if status.success() {
                            None
                        } else {
                            Some(format!("{} exited with status: {}", label, status))
                        });
                        break;
                    }
                }
                if let Some(failure) = exited {
                    break failure;
                }
                if let Ok(Some(status)) = backend.try_wait() {
                    eprintln!("\n⚠️  Backend exited ({})", status);
                    break if status.success() {
                        None
                    } else {
                        Some(format!("Backend exited with status: {}", status))
                    };
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break None,
        }
    };

    // Cleanup all child process trees
    for (_, mut child, _) in frontends {
        kill_process_tree(&mut child);
    }
    kill_process_tree(&mut backend);

    if let Some(msg) = exit_failure {
        anyhow::bail!(msg);
    }

    Ok(())
}

fn cleanup_children(frontends: &mut [(usize, Child, String)], backend: &mut Child) {
    for (_, child, _) in frontends.iter_mut() {
        kill_process_tree(child);
    }
    kill_process_tree(backend);
}

fn run_tui(mut frontends: Vec<(usize, Child, String)>, mut backend: Child) -> Result<()> {
    let (tx, rx) = mpsc::channel();

    // Spawn log readers for all frontends
    for (idx, child, _) in frontends.iter_mut() {
        let idx = *idx;
        let tx_fe = tx.clone();
        if let Some(stdout) = child.stdout.take() {
            thread::spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines().map_while(Result::ok) {
                    let _ = tx_fe.send(LogSource::Frontend(idx, line));
                }
            });
        }

        let tx_fe_err = tx.clone();
        if let Some(stderr) = child.stderr.take() {
            thread::spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    let _ = tx_fe_err.send(LogSource::Frontend(idx, line));
                }
            });
        }
    }

    let tx_be = tx.clone();
    if let Some(stdout) = backend.stdout.take() {
        thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                let _ = tx_be.send(LogSource::Backend(line));
            }
        });
    }

    // Spawn log readers for backend stderr
    let tx_be_err = tx.clone();
    if let Some(stderr) = backend.stderr.take() {
        thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                let _ = tx_be_err.send(LogSource::Backend(line));
            }
        });
    }

    // Setup terminal with RAII guard so raw mode / alternate screen are always restored
    let mut guard = match TerminalGuard::enter() {
        Ok(guard) => guard,
        Err(err) => {
            cleanup_children(&mut frontends, &mut backend);
            return Err(err);
        }
    };
    let backend_term = CrosstermBackend::new(std::io::stdout());
    let mut terminal = match Terminal::new(backend_term) {
        Ok(term) => term,
        Err(err) => {
            cleanup_children(&mut frontends, &mut backend);
            return Err(err.into());
        }
    };

    let frontend_titles = frontends.iter().map(|(_, _, path)| path.clone()).collect();
    let mut state = TuiState::new(frontend_titles);

    let loop_result: Result<()> = (|| {
        loop {
            // Collect logs
            while let Ok(log) = rx.try_recv() {
                match log {
                    LogSource::Frontend(idx, line) => {
                        if idx < state.frontend_logs.len() {
                            state.frontend_logs[idx].push(line);
                        }
                    }
                    LogSource::Backend(line) => state.backend_logs.push(line),
                }
            }

            // Draw UI
            terminal.draw(|f| state.draw(f))?;

            // Handle input
            if event::poll(Duration::from_millis(100))? {
                if let Event::Key(key) = event::read()? {
                    if state.handle_key(key) {
                        break;
                    }
                }
            }

            // Check if processes exited
            for (idx, (_, child, _)) in frontends.iter_mut().enumerate() {
                if !state.frontend_exited[idx] {
                    if let Some(status) = child.try_wait()? {
                        state.frontend_exited[idx] = true;
                        state.frontend_logs[idx].push(format!(
                            "⚠️  Frontend process exited with status: {}",
                            status
                        ));
                    }
                }
            }
            if !state.backend_exited {
                if let Some(status) = backend.try_wait()? {
                    state.backend_exited = true;
                    state.backend_logs.push(format!(
                        "⚠️  Backend process exited with status: {}",
                        status
                    ));
                }
            }
        }
        Ok(())
    })();

    // Always clean up child processes and restore terminal state
    cleanup_children(&mut frontends, &mut backend);
    let restore_result = guard.restore();

    loop_result?;
    restore_result
}

fn infer_spa_config(base_dir: &Path) -> Result<SpaConfig> {
    let working_dir = infer::find_frontend_dir(base_dir)?;
    let abs_working_dir = base_dir.join(&working_dir);
    let output_dir = infer::find_output_dir(&abs_working_dir);

    // Use library's smart inference for dev command and port
    let inferred = heisenberg::utils::infer_from_build_dir(&output_dir)
        .unwrap_or_else(|_| heisenberg::utils::InferredConfig::default_for_dir(&output_dir));

    Ok(SpaConfig {
        name: None,
        working_dir,
        output_dir: output_dir
            .strip_prefix(base_dir)
            .unwrap_or(&output_dir)
            .to_path_buf(),
        dev_command: Some(inferred.dev_command.join(" ")),
        build_command: None,
        dev_server: Some(inferred.dev_url),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::TempDir;

    #[test]
    fn test_run_args_parse_extracts_no_tui() {
        let args = RunArgs::parse(vec!["--no-tui".to_string(), "--release".to_string()]);
        assert!(args.no_tui);
        assert_eq!(args.cargo_args, vec!["--release"]);
    }

    #[test]
    fn test_run_args_parse_without_no_tui() {
        let args = RunArgs::parse(vec!["--release".to_string()]);
        assert!(!args.no_tui);
        assert_eq!(args.cargo_args, vec!["--release"]);
    }

    #[test]
    fn test_check_needs_install_no_node_modules() {
        let temp = TempDir::new().unwrap();
        fs::write(temp.path().join("package.json"), "{}").unwrap();

        assert!(check_needs_install(
            &temp.path().join("node_modules"),
            &temp.path().join("package.json")
        ));
    }

    #[test]
    fn test_check_needs_install_stale_node_modules() {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("node_modules")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
        fs::write(temp.path().join("package.json"), "{}").unwrap();

        assert!(check_needs_install(
            &temp.path().join("node_modules"),
            &temp.path().join("package.json")
        ));
    }

    #[test]
    fn test_check_needs_install_fresh_node_modules() {
        let temp = TempDir::new().unwrap();
        fs::write(temp.path().join("package.json"), "{}").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
        fs::create_dir_all(temp.path().join("node_modules")).unwrap();

        assert!(!check_needs_install(
            &temp.path().join("node_modules"),
            &temp.path().join("package.json")
        ));
    }

    #[test]
    fn test_infer_spa_config_sets_working_and_output_dir() {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("web")).unwrap();
        fs::write(temp.path().join("web/package.json"), "{}").unwrap();

        let config = infer_spa_config(temp.path()).unwrap();
        assert_eq!(config.working_dir, PathBuf::from("./web"));
    }

    #[test]
    fn test_infer_spa_config_includes_dev_command() {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("web")).unwrap();
        fs::write(temp.path().join("web/package.json"), "{}").unwrap();

        let config = infer_spa_config(temp.path()).unwrap();
        assert!(config.dev_command.is_some());
    }

    #[test]
    fn test_infer_spa_config_includes_dev_server() {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("web")).unwrap();
        fs::write(temp.path().join("web/package.json"), "{}").unwrap();

        let config = infer_spa_config(temp.path()).unwrap();
        assert!(config.dev_server.is_some());
    }

    #[test]
    fn test_infer_spa_config_no_build_command() {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("web")).unwrap();
        fs::write(temp.path().join("web/package.json"), "{}").unwrap();

        let config = infer_spa_config(temp.path()).unwrap();
        assert!(config.build_command.is_none());
    }

    #[test]
    fn test_check_needs_install_false_without_package_json() {
        let temp = TempDir::new().unwrap();
        assert!(!check_needs_install(
            &temp.path().join("node_modules"),
            &temp.path().join("package.json")
        ));
    }

    #[test]
    fn test_resolve_dev_command_uses_detected_package_manager() {
        let temp = TempDir::new().unwrap();
        let web = temp.path().join("web");
        fs::create_dir_all(&web).unwrap();
        fs::write(web.join("package.json"), r#"{"scripts":{"dev":"vite"}}"#).unwrap();
        fs::write(web.join("pnpm-lock.yaml"), "").unwrap();

        let spa = SpaConfig {
            name: None,
            working_dir: PathBuf::from("./web"),
            output_dir: PathBuf::from("./web/dist"),
            dev_command: None,
            build_command: None,
            dev_server: None,
        };
        assert_eq!(
            resolve_dev_command(&spa, &web),
            "pnpm install && pnpm run dev"
        );

        // Explicit command overrides lockfile
        let explicit = SpaConfig {
            dev_command: Some("bun run dev".to_string()),
            ..spa
        };
        assert_eq!(
            resolve_dev_command(&explicit, &web),
            "bun install && bun run dev"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_run_plain_returns_error_on_child_crash() {
        let fe = shell_command("exit 1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let be = shell_command("sleep 30")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();

        let result = run_plain(vec![(0, fe, "./web".to_string())], be);
        assert!(
            result.is_err(),
            "run_plain should return an error when a child exits non-zero"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_run_plain_shutdown_kills_children_cleanly() {
        let fe = shell_command("sleep 30")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let be = shell_command("sleep 30")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let fe_pid = fe.id();
        let be_pid = be.id();

        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            let _ = tx.send(());
        });

        let result = run_plain_with_shutdown(vec![(0, fe, "./web".to_string())], be, rx);
        assert!(result.is_ok(), "shutdown should return Ok: {result:?}");

        for pid in [fe_pid, be_pid] {
            let alive = Command::new("ps")
                .args(["-p", &pid.to_string()])
                .output()
                .unwrap()
                .status
                .success();
            assert!(!alive, "child pid {pid} should have been terminated");
        }
    }

    #[test]
    fn test_display_working_dir_avoids_double_dot_slash() {
        assert_eq!(
            display_working_dir(Path::new("."), Path::new("./web")),
            "./web"
        );
        assert_eq!(display_working_dir(Path::new("."), Path::new("web")), "web");
        assert_eq!(
            display_working_dir(Path::new("/project"), Path::new("web")),
            std::path::PathBuf::from("/project")
                .join("web")
                .display()
                .to_string()
        );
    }

    #[test]
    fn test_tui_ignores_key_release_events() {
        let mut state = TuiState::new(vec!["./web".to_string()]);
        state.backend_logs = (0..20).map(|i| format!("line {i}")).collect();
        state.last_visible_height = 5;

        // Release events (emitted on Windows) must be ignored
        let release_q = KeyEvent::new_with_kind(
            KeyCode::Char('q'),
            KeyModifiers::NONE,
            KeyEventKind::Release,
        );
        assert!(!state.handle_key(release_q));

        let release_up =
            KeyEvent::new_with_kind(KeyCode::Up, KeyModifiers::NONE, KeyEventKind::Release);
        assert!(!state.handle_key(release_up));
        assert_eq!(state.scroll_offset, 0);

        // Press events work
        let press_up =
            KeyEvent::new_with_kind(KeyCode::Up, KeyModifiers::NONE, KeyEventKind::Press);
        assert!(!state.handle_key(press_up));
        assert_eq!(state.scroll_offset, 1);

        // Plain 'c' does not exit, Ctrl+C does
        let plain_c =
            KeyEvent::new_with_kind(KeyCode::Char('c'), KeyModifiers::NONE, KeyEventKind::Press);
        assert!(!state.handle_key(plain_c));

        let ctrl_c = KeyEvent::new_with_kind(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
            KeyEventKind::Press,
        );
        assert!(state.handle_key(ctrl_c));

        let press_q =
            KeyEvent::new_with_kind(KeyCode::Char('q'), KeyModifiers::NONE, KeyEventKind::Press);
        assert!(state.handle_key(press_q));
    }

    #[test]
    fn test_tui_scroll_clamping_and_rendering() {
        use ratatui::backend::TestBackend;

        let mut state = TuiState::new(vec!["./web".to_string()]);
        state.backend_logs = (0..10).map(|i| format!("backend-line-{i}")).collect();

        let backend = TestBackend::new(60, 13);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.draw(|f| state.draw(f)).unwrap();

        // Pane title shows ./web (not ././web)
        let buffer = terminal.backend().buffer();
        let top_row: String = (0..60).map(|x| buffer[(x, 0)].symbol()).collect();
        assert!(top_row.contains("Frontend 1 (./web)"), "top row: {top_row}");

        // Pressing Home scrolls to the oldest lines rather than blanking the pane
        let home = KeyEvent::new_with_kind(KeyCode::Home, KeyModifiers::NONE, KeyEventKind::Press);
        state.handle_key(home);
        terminal.draw(|f| state.draw(f)).unwrap();

        let rendered: String = (0..13)
            .map(|y| {
                (0..60)
                    .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            rendered.contains("backend-line-0"),
            "Home should display first backend line, got:\n{rendered}"
        );

        // Tiny terminals must not panic
        for (w, h) in [(0, 0), (1, 1), (10, 3)] {
            let mut tiny = Terminal::new(TestBackend::new(w, h)).unwrap();
            tiny.draw(|f| state.draw(f)).unwrap();
        }
    }

    #[test]
    fn test_tui_scroll_keys_exit_banner_and_multi_frontend() {
        use ratatui::backend::TestBackend;

        let mut state = TuiState::new(vec!["./app".to_string(), "./admin".to_string()]);
        state.frontend_logs[0].push("app ready".to_string());
        state.frontend_logs[1].push("admin ready".to_string());
        state.backend_logs = (0..30).map(|i| format!("log-{i}")).collect();
        state.last_visible_height = 5;

        let press = |code| KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Press);

        assert!(!state.handle_key(press(KeyCode::PageUp)));
        assert_eq!(state.scroll_offset, 10);
        assert!(!state.handle_key(press(KeyCode::Down)));
        assert_eq!(state.scroll_offset, 9);
        assert!(!state.handle_key(press(KeyCode::PageDown)));
        assert_eq!(state.scroll_offset, 0);
        assert!(!state.handle_key(press(KeyCode::PageUp)));
        assert!(!state.handle_key(press(KeyCode::End)));
        assert_eq!(state.scroll_offset, 0);
        assert!(!state.handle_key(press(KeyCode::Char('x'))));
        assert!(state.handle_key(press(KeyCode::Esc)));

        // Render scrolled state with exited process warning across 2 frontends
        state.scroll_offset = 4;
        state.backend_exited = true;
        let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        terminal.draw(|f| state.draw(f)).unwrap();

        let rendered: String = (0..20)
            .map(|y| {
                (0..80)
                    .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("Frontend 1 (./app)"), "{rendered}");
        assert!(rendered.contains("Frontend 2 (./admin)"), "{rendered}");
        assert!(rendered.contains("↑4 lines"), "{rendered}");
        assert!(rendered.contains("Process exited"), "{rendered}");
    }

    #[cfg(unix)]
    #[test]
    fn test_run_plain_clean_and_error_exit_paths() {
        // 1. Frontend prints stdout/stderr and exits 0 -> Ok
        let fe = shell_command("echo fe-out; echo fe-err >&2; exit 0")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let be = shell_command("sleep 30")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (_tx, rx) = mpsc::channel();
        assert!(run_plain_with_shutdown(vec![(0, fe, "./web".to_string())], be, rx).is_ok());

        // 2. Backend prints stdout/stderr and exits 0 -> Ok
        let fe = shell_command("sleep 30")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let be = shell_command("echo be-out; echo be-err >&2; exit 0")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (_tx, rx) = mpsc::channel();
        assert!(run_plain_with_shutdown(vec![(0, fe, "./web".to_string())], be, rx).is_ok());

        // 3. Backend crashes -> Err
        let fe = shell_command("sleep 30")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let be = shell_command("exit 2")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (_tx, rx) = mpsc::channel();
        assert!(run_plain_with_shutdown(vec![(0, fe, "./web".to_string())], be, rx).is_err());

        // 4. Child exits while grandchild keeps stdout open -> caught via try_wait() timeout loop
        let fe = shell_command("(sleep 5) & exit 1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let be = shell_command("sleep 30")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (_tx, rx) = mpsc::channel();
        assert!(run_plain_with_shutdown(vec![(0, fe, "./web".to_string())], be, rx).is_err());

        let fe = shell_command("sleep 30")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let be = shell_command("(sleep 5) & exit 0")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (_tx, rx) = mpsc::channel();
        assert!(run_plain_with_shutdown(vec![(0, fe, "./web".to_string())], be, rx).is_ok());
    }

    #[test]
    fn test_run_in_dir_errors_and_cleans_up_spawned_frontends() {
        // Missing frontend and no config
        let empty = TempDir::new().unwrap();
        assert!(run_in_dir(empty.path(), vec!["--no-tui".to_string()]).is_err());

        // First frontend starts cleanly, second working_dir doesn't exist -> first is cleaned up
        let temp = TempDir::new().unwrap();
        let app = temp.path().join("app");
        fs::create_dir_all(app.join("node_modules")).unwrap();
        fs::write(app.join("package.json"), "{}").unwrap();
        fs::write(
            temp.path().join("heisenberg.toml"),
            r#"
[[spa]]
name = "app"
working_dir = "./app"
output_dir = "./app/dist"
dev_command = "echo ok"

[[spa]]
name = "missing"
working_dir = "./does-not-exist"
output_dir = "./does-not-exist/dist"
dev_command = "echo ok"
"#,
        )
        .unwrap();

        let err = run_in_dir(temp.path(), vec!["--no-tui".to_string()]).unwrap_err();
        assert!(
            err.to_string().contains("Failed to start frontend"),
            "{err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_run_tui_without_tty_errors_and_cleans_up_children() {
        use std::io::IsTerminal;

        if std::io::stdout().is_terminal() {
            return;
        }
        let fe = shell_command("sleep 30")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let be = shell_command("sleep 30")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let fe_pid = fe.id();
        let be_pid = be.id();

        assert!(run_tui(vec![(0, fe, "./web".to_string())], be).is_err());

        for pid in [fe_pid, be_pid] {
            let alive = Command::new("ps")
                .args(["-p", &pid.to_string()])
                .output()
                .unwrap()
                .status
                .success();
            assert!(!alive, "child pid {pid} should have been terminated");
        }
    }
}
