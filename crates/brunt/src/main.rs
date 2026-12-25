use std::env;
use std::process::ExitCode;

use brunt_collection::{HttpMethod, RequestSpec};
use brunt_engine::can_start;
use brunt_http::PhaseTimings;
use brunt_plan::ExecutionPlan;
use brunt_report::format_summary;
use brunt_tui::DashboardHeader;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version" | "-V") => {
            println!("brunt {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("--help" | "-h") | None => {
            print_usage();
            ExitCode::SUCCESS
        }
        Some(cmd @ ("send" | "load" | "check" | "compare")) => {
            // Wire workspace crates during early scaffold phase.
            let _ = (
                HttpMethod::Get,
                PhaseTimings::default(),
                DashboardHeader {
                    scenario: String::new(),
                    counts: Default::default(),
                },
            );
            let dummy = ExecutionPlan::single(RequestSpec {
                name: String::new(),
                method: HttpMethod::Get,
                url: String::new(),
                headers: Default::default(),
                body: None,
            });
            if let Some(counts) = can_start(&dummy) {
                eprintln!(
                    "brunt {cmd}: not yet implemented ({})",
                    format_summary(counts)
                );
            }
            ExitCode::from(2)
        }
        Some(other) => {
            eprintln!("error: unknown command '{other}'\n");
            print_usage();
            ExitCode::from(2)
        }
    }
}

fn print_usage() {
    println!(
        "\
brunt {} — terminal API debugger and load tester for Bruno collections

USAGE:
    brunt <COMMAND> [OPTIONS]

COMMANDS:
    send       Send a single request with full request/response and phase timings
    load       Run a load test against a request, directory, or scenario
    check      Validate collection compatibility before running a load test
    compare    Compare two saved JSON benchmark reports

OPTIONS:
    -h, --help       Print help information
    -V, --version    Print version information",
        env!("CARGO_PKG_VERSION")
    );
}
