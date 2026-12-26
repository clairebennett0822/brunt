mod check;
mod cli;
mod compare;
mod redact;
mod send;

use std::process::ExitCode;

use brunt_engine::can_start;
use brunt_plan::ExecutionPlan;
use brunt_report::{EXIT_USAGE_ERROR, format_summary};
use brunt_tui::DashboardHeader;
use clap::Parser;

use crate::cli::{Cli, Command, LoadArgs};

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Check(args) => check::run(args),
        Command::Send(args) => send::run(args),
        Command::Compare(args) => compare::run(args),
        Command::Load(args) => run_load_placeholder(args),
    }
}

fn run_load_placeholder(args: LoadArgs) -> ExitCode {
    // Keep engine/tui workspace crates wired until #6 (`brunt-engine`) and #7 (`brunt-tui`) land.
    let _ = (
        args,
        DashboardHeader {
            scenario: String::new(),
            counts: Default::default(),
        },
    );
    let dummy = ExecutionPlan::default();
    if let Some(counts) = can_start(&dummy) {
        eprintln!(
            "brunt load: not yet implemented ({})",
            format_summary(counts)
        );
    } else {
        eprintln!("brunt load: not yet implemented (waiting on brunt-engine #6)");
    }
    ExitCode::from(EXIT_USAGE_ERROR)
}
