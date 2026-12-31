use cargo_heisenberg::cli::{parse_args, ParsedCommand};
use cargo_heisenberg::commands;

fn main() -> anyhow::Result<()> {
    let command = match parse_args(std::env::args()) {
        Ok(cmd) => cmd,
        Err(err) => err.exit(),
    };

    match command {
        ParsedCommand::Init => commands::init::run(),
        ParsedCommand::Build { cargo_args } => commands::build::run(cargo_args),
        ParsedCommand::Run {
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
