//! CLI argument parsing with single-`--` forwarding to Cargo and user binaries.

use crate::commands::run::RunArgs;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "cargo")]
#[command(bin_name = "cargo")]
enum CargoCli {
    Heisenberg(HeisenbergCli),
}

#[derive(clap::Args)]
#[command(author, version, about = "Heisenberg build orchestration", long_about = None)]
struct HeisenbergCli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize heisenberg.toml with inferred defaults
    Init,
    /// Build frontend assets then run cargo build
    Build {
        /// Arguments to pass to cargo build, such as --release
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        cargo_args: Vec<String>,
    },
    /// Start frontend dev server and run cargo run with TUI
    ///
    /// Use --no-tui to output logs directly (useful for copying errors).
    /// Pass flags for your own binary after a single `--`, e.g.:
    /// `cargo heisenberg run --no-tui --release -- --port 8080`
    Run {
        /// Print plain logs instead of the split-pane TUI
        #[arg(long)]
        no_tui: bool,
        /// Arguments to pass to cargo run, such as --release.
        /// Put arguments for your own program after a single `--`.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        cargo_args: Vec<String>,
    },
}

/// Parsed CLI command ready for dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedCommand {
    /// `cargo heisenberg init`
    Init,
    /// `cargo heisenberg build [cargo_args...]`
    Build {
        /// Arguments forwarded verbatim to `cargo build`
        cargo_args: Vec<String>,
    },
    /// `cargo heisenberg run [--no-tui] [cargo_args...] [-- app_args...]`
    Run {
        /// Whether to disable the TUI and stream plain logs
        no_tui: bool,
        /// Arguments forwarded verbatim to `cargo run` (preserving a single `--`)
        cargo_args: Vec<String>,
    },
}

/// Returns `true` if `-h` or `--help` appears before any `--` separator.
fn wants_help(args: &[String]) -> bool {
    for arg in args {
        if arg == "--" {
            return false;
        }
        if arg == "-h" || arg == "--help" {
            return true;
        }
    }
    false
}

/// Parse CLI arguments from an iterator (typically `std::env::args()`).
///
/// Clap consumes the first bare `--` as its own end-of-options marker, which would
/// break `cargo heisenberg run -- --port 8080` and `cargo heisenberg run --no-tui -- --port 8080`.
/// To preserve single-`--` forwarding while keeping clap's `--help`, `--version`, and
/// subcommand diagnostics intact, `run` and `build` arguments (when not requesting help)
/// are parsed directly from the raw argv slice.
pub fn parse_args<I, S>(iter: I) -> Result<ParsedCommand, clap::Error>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let raw: Vec<String> = iter.into_iter().map(Into::into).collect();

    if raw.get(1).map(String::as_str) == Some("heisenberg") {
        if let Some(subcmd) = raw.get(2).map(String::as_str) {
            let tail = &raw[3..];
            match subcmd {
                "run" if !wants_help(tail) => {
                    let parsed = RunArgs::parse(tail.to_vec());
                    return Ok(ParsedCommand::Run {
                        no_tui: parsed.no_tui,
                        cargo_args: parsed.cargo_args,
                    });
                }
                "build" if !wants_help(tail) => {
                    // Accept both `cargo heisenberg build --release` and
                    // legacy `cargo heisenberg build -- --release`
                    let cargo_args = if tail.first().map(String::as_str) == Some("--") {
                        tail[1..].to_vec()
                    } else {
                        tail.to_vec()
                    };
                    return Ok(ParsedCommand::Build { cargo_args });
                }
                _ => {}
            }
        }
    }

    let CargoCli::Heisenberg(cli) = CargoCli::try_parse_from(&raw)?;
    Ok(match cli.command {
        Commands::Init => ParsedCommand::Init,
        Commands::Build { cargo_args } => ParsedCommand::Build { cargo_args },
        Commands::Run { no_tui, cargo_args } => ParsedCommand::Run { no_tui, cargo_args },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<ParsedCommand, clap::Error> {
        let mut full = vec!["cargo", "heisenberg"];
        full.extend_from_slice(args);
        parse_args(full)
    }

    #[test]
    fn run_preserves_single_double_dash_for_app_args() {
        assert_eq!(
            parse(&["run", "--no-tui", "--release", "--", "--port", "8080"]).unwrap(),
            ParsedCommand::Run {
                no_tui: true,
                cargo_args: vec![
                    "--release".into(),
                    "--".into(),
                    "--port".into(),
                    "8080".into()
                ],
            }
        );

        assert_eq!(
            parse(&["run", "--no-tui", "--", "--port", "8080"]).unwrap(),
            ParsedCommand::Run {
                no_tui: true,
                cargo_args: vec!["--".into(), "--port".into(), "8080".into()],
            }
        );

        assert_eq!(
            parse(&["run", "--", "--port", "8080"]).unwrap(),
            ParsedCommand::Run {
                no_tui: false,
                cargo_args: vec!["--".into(), "--port".into(), "8080".into()],
            }
        );
    }

    #[test]
    fn run_handles_no_tui_before_and_after_double_dash() {
        // Before `--`: consumed by Heisenberg
        assert_eq!(
            parse(&["run", "--release", "--no-tui", "--", "--port", "8080"]).unwrap(),
            ParsedCommand::Run {
                no_tui: true,
                cargo_args: vec![
                    "--release".into(),
                    "--".into(),
                    "--port".into(),
                    "8080".into()
                ],
            }
        );

        // After `--`: forwarded to user's binary, NOT consumed by Heisenberg
        assert_eq!(
            parse(&["run", "--", "--no-tui"]).unwrap(),
            ParsedCommand::Run {
                no_tui: false,
                cargo_args: vec!["--".into(), "--no-tui".into()],
            }
        );

        // `--help` after `--` is forwarded to user's binary, not treated as CLI help
        assert_eq!(
            parse(&["run", "--release", "--", "--help"]).unwrap(),
            ParsedCommand::Run {
                no_tui: false,
                cargo_args: vec!["--release".into(), "--".into(), "--help".into()],
            }
        );
    }

    #[test]
    fn build_forwards_cargo_flags_and_optional_separator() {
        assert_eq!(
            parse(&["build", "--release", "--manifest-path", "api/Cargo.toml"]).unwrap(),
            ParsedCommand::Build {
                cargo_args: vec![
                    "--release".into(),
                    "--manifest-path".into(),
                    "api/Cargo.toml".into()
                ],
            }
        );

        assert_eq!(
            parse(&["build", "--", "--release"]).unwrap(),
            ParsedCommand::Build {
                cargo_args: vec!["--release".into()],
            }
        );
    }

    #[test]
    fn help_version_init_and_unknown_subcommand_use_clap() {
        assert_eq!(parse(&["init"]).unwrap(), ParsedCommand::Init);

        for help_args in [
            &["--help"][..],
            &["--version"],
            &["init", "--help"],
            &["build", "--help"],
            &["run", "--help"],
            &["run", "--no-tui", "-h"],
        ] {
            let err = parse(help_args).unwrap_err();
            assert!(
                matches!(
                    err.kind(),
                    clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
                ),
                "unexpected error for {help_args:?}: {err}"
            );
        }

        let unknown = parse(&["unknown"]).unwrap_err();
        assert_eq!(unknown.kind(), clap::error::ErrorKind::InvalidSubcommand);
    }
}
