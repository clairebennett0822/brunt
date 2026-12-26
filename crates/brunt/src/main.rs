mod check;
mod cli;
mod compare;
mod redact;
mod send;

use std::process::ExitCode;

use brunt_engine::LoadModel;
use brunt_report::EXIT_USAGE_ERROR;
use brunt_stats::SummaryCounts;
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
    // Keep engine/stats/tui workspace crates wired until `brunt load` is connected to #6 and #7.
    let _ = (
        args,
        LoadModel::FixedConcurrency { vus: 1 },
        DashboardHeader {
            scenario: String::new(),
            counts: SummaryCounts::default(),
        },
    );
    eprintln!("brunt load: CLI wiring is in progress (see #7)");
    ExitCode::from(EXIT_USAGE_ERROR)
}
