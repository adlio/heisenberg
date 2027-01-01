//! Integration tests for the cargo-heisenberg CLI binary.
//!
//! These tests verify the CLI argument parsing and command behavior
//! using the actual binary.

use assert_cmd::Command;
use predicates::prelude::*;
use std::fs;
use tempfile::TempDir;

fn cargo_heisenberg() -> Command {
    Command::new(assert_cmd::cargo::cargo_bin!("cargo-heisenberg"))
}

#[test]
fn test_help_flag() {
    cargo_heisenberg()
        .arg("heisenberg")
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("Heisenberg build orchestration"));
}

#[test]
fn test_version_flag() {
    cargo_heisenberg()
        .arg("heisenberg")
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::contains("cargo-heisenberg"));
}

#[test]
fn test_init_help() {
    cargo_heisenberg()
        .arg("heisenberg")
        .arg("init")
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("Initialize"));
}

#[test]
fn test_build_help() {
    cargo_heisenberg()
        .arg("heisenberg")
        .arg("build")
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("Build frontend"));
}

#[test]
fn test_run_help() {
    cargo_heisenberg()
        .arg("heisenberg")
        .arg("run")
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("Start frontend"));
}

#[test]
fn test_init_creates_config_file() {
    let temp_dir = TempDir::new().unwrap();

    // Create a web directory with package.json
    let web_dir = temp_dir.path().join("web");
    fs::create_dir_all(&web_dir).unwrap();
    fs::write(web_dir.join("package.json"), "{}").unwrap();

    cargo_heisenberg()
        .arg("heisenberg")
        .arg("init")
        .current_dir(temp_dir.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("Created heisenberg.toml"));

    // Verify file was created
    let config_path = temp_dir.path().join("heisenberg.toml");
    assert!(config_path.exists());

    let content = fs::read_to_string(&config_path).unwrap();
    assert!(content.contains("[spa]"));
    assert!(content.contains("working_dir"));
}

#[test]
fn test_init_fails_when_config_exists() {
    let temp_dir = TempDir::new().unwrap();

    // Create existing config
    fs::write(temp_dir.path().join("heisenberg.toml"), "existing").unwrap();

    // Create a web directory with package.json
    let web_dir = temp_dir.path().join("web");
    fs::create_dir_all(&web_dir).unwrap();
    fs::write(web_dir.join("package.json"), "{}").unwrap();

    cargo_heisenberg()
        .arg("heisenberg")
        .arg("init")
        .current_dir(temp_dir.path())
        .assert()
        .failure()
        .stderr(predicate::str::contains("already exists"));
}

#[test]
fn test_init_fails_when_no_frontend() {
    let temp_dir = TempDir::new().unwrap();

    cargo_heisenberg()
        .arg("heisenberg")
        .arg("init")
        .current_dir(temp_dir.path())
        .assert()
        .failure()
        .stderr(predicate::str::contains("Could not find package.json"));
}

#[test]
fn test_unknown_subcommand() {
    cargo_heisenberg()
        .arg("heisenberg")
        .arg("unknown")
        .assert()
        .failure()
        .stderr(predicate::str::contains("error"));
}

/// Flags for cargo work without a separating `--`, as the README shows.
#[test]
fn test_cargo_flags_are_accepted() {
    for args in [
        &["build", "--release"][..],
        &["build", "--", "--release"],
        &["run", "--no-tui"],
        &["run", "--no-tui", "--release"],
        &["run", "--release", "--no-tui"],
        &["run", "--", "--no-tui"],
    ] {
        // An empty directory fails after argument parsing, without starting anything
        let temp_dir = TempDir::new().unwrap();
        cargo_heisenberg()
            .arg("heisenberg")
            .args(args)
            .current_dir(temp_dir.path())
            .assert()
            .failure()
            .stderr(predicate::str::contains("No frontend found"));
    }
}

#[test]
fn test_malformed_config_is_reported() {
    let temp_dir = TempDir::new().unwrap();
    fs::write(temp_dir.path().join("heisenberg.toml"), "[spa").unwrap();

    cargo_heisenberg()
        .args(["heisenberg", "build"])
        .current_dir(temp_dir.path())
        .assert()
        .failure()
        .stderr(predicate::str::contains("Failed to parse config"));
}

#[test]
fn test_init_detects_split_repo_and_omits_output_dir() {
    let temp_dir = TempDir::new().unwrap();
    fs::create_dir_all(temp_dir.path().join("ui")).unwrap();
    fs::write(temp_dir.path().join("ui/package.json"), "{}").unwrap();
    fs::create_dir_all(temp_dir.path().join("api")).unwrap();
    fs::write(
        temp_dir.path().join("api/Cargo.toml"),
        "[package]\nname = \"api\"\nversion = \"0.1.0\"\n[dependencies]\nheisenberg = \"0.7\"\n",
    )
    .unwrap();

    cargo_heisenberg()
        .args(["heisenberg", "init"])
        .current_dir(temp_dir.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("Created heisenberg.toml"));

    let content = fs::read_to_string(temp_dir.path().join("heisenberg.toml")).unwrap();
    assert!(content.contains("[backend]"), "{content}");
    assert!(content.contains("working_dir = \"./api\""), "{content}");
    assert!(content.contains("working_dir = \"./ui\""), "{content}");
    assert!(!content.contains("output_dir"), "{content}");
}

#[test]
fn test_init_detects_virtual_workspace_backend() {
    let temp_dir = TempDir::new().unwrap();
    fs::create_dir_all(temp_dir.path().join("web")).unwrap();
    fs::write(temp_dir.path().join("web/package.json"), "{}").unwrap();
    fs::write(
        temp_dir.path().join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/*\"]\n",
    )
    .unwrap();
    fs::create_dir_all(temp_dir.path().join("crates/server")).unwrap();
    fs::write(
        temp_dir.path().join("crates/server/Cargo.toml"),
        "[package]\nname = \"my-server\"\nversion = \"0.1.0\"\n[dependencies]\nheisenberg = \"0.7\"\n",
    )
    .unwrap();

    cargo_heisenberg()
        .args(["heisenberg", "init"])
        .current_dir(temp_dir.path())
        .assert()
        .success();

    let content = fs::read_to_string(temp_dir.path().join("heisenberg.toml")).unwrap();
    assert!(content.contains("package = \"my-server\""), "{content}");
}

#[test]
fn test_build_works_in_split_repo_from_root_and_backend_subdir() {
    let temp_dir = TempDir::new().unwrap();
    fs::create_dir(temp_dir.path().join(".git")).unwrap();

    let ui = temp_dir.path().join("ui");
    fs::create_dir_all(ui.join("node_modules")).unwrap();
    fs::write(
        ui.join("package.json"),
        r#"{"scripts":{"build":"echo ui-built"}}"#,
    )
    .unwrap();

    let api = temp_dir.path().join("api");
    fs::create_dir_all(api.join("src")).unwrap();
    fs::write(
        api.join("Cargo.toml"),
        "[package]\nname = \"cli-split-api\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(api.join("src/main.rs"), "fn main() {}\n").unwrap();

    // From repo root (no root Cargo.toml, no heisenberg.toml)
    cargo_heisenberg()
        .args(["heisenberg", "build"])
        .current_dir(temp_dir.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("Build complete"));

    // From api/ subdirectory
    cargo_heisenberg()
        .args(["heisenberg", "build"])
        .current_dir(&api)
        .assert()
        .success()
        .stdout(predicate::str::contains("Build complete"));
}

#[cfg(unix)]
#[test]
fn test_run_single_double_dash_forwards_app_args_to_binary() {
    let temp_dir = TempDir::new().unwrap();
    fs::create_dir_all(temp_dir.path().join("src")).unwrap();
    fs::create_dir_all(temp_dir.path().join("web/node_modules")).unwrap();
    fs::write(temp_dir.path().join("web/package.json"), "{}").unwrap();
    fs::write(
        temp_dir.path().join("Cargo.toml"),
        "[package]\nname = \"arg-echo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        temp_dir.path().join("src/main.rs"),
        r#"fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    println!("APP_ARGS={}", args.join("|"));
}
"#,
    )
    .unwrap();
    fs::write(
        temp_dir.path().join("heisenberg.toml"),
        "[spa]\nworking_dir = \"./web\"\ndev_command = \"sleep 30\"\n",
    )
    .unwrap();

    // Single `--` after `--no-tui` forwards `--port 8080` directly to the user's binary
    cargo_heisenberg()
        .args(["heisenberg", "run", "--no-tui", "--", "--port", "8080"])
        .current_dir(temp_dir.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("APP_ARGS=--port|8080"));

    // `--no-tui` after `--` is forwarded to the user's binary alongside other flags
    cargo_heisenberg()
        .args([
            "heisenberg",
            "run",
            "--no-tui",
            "--quiet",
            "--",
            "--no-tui",
            "--port",
            "9090",
        ])
        .current_dir(temp_dir.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("APP_ARGS=--no-tui|--port|9090"));
}
