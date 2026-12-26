mod commands;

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
    /// Use --no-tui to output logs directly (useful for copying errors)
    Run {
        /// Print plain logs instead of the split-pane TUI
        #[arg(long)]
        no_tui: bool,
        /// Arguments to pass to cargo run, such as --release.
        /// Put arguments for your own program after a `--` that follows them
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        cargo_args: Vec<String>,
    },
}

fn main() -> anyhow::Result<()> {
    let CargoCli::Heisenberg(cli) = CargoCli::parse();

    match cli.command {
        Commands::Init => commands::init::run(),
        Commands::Build { cargo_args } => commands::build::run(cargo_args),
        Commands::Run {
            no_tui,
            mut cargo_args,
        } => {
            if no_tui {
                cargo_args.insert(0, "--no-tui".to_string());
            }
            commands::run::run(cargo_args)
        }
    }
}
