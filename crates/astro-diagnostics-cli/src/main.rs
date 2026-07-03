mod cli;
mod commands;

use std::process::ExitCode;

use clap::Parser;

use cli::{Cli, Command};

fn main() -> ExitCode {
    let cli = Cli::parse();

    match cli.command {
        Command::Check(command) => commands::run_check(command),
        Command::Diff(command) => commands::run_diff(command),
    }
}
