mod check;
mod cli;
mod compare;
mod load;
mod redact;
mod send;

use std::process::ExitCode;

use clap::Parser;

use crate::cli::{Cli, Command};

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Check(args) => check::run(args),
        Command::Send(args) => send::run(args),
        Command::Compare(args) => compare::run(args),
        Command::Load(args) => load::run(args),
    }
}
