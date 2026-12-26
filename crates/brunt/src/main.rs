use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use brunt_collection::HttpMethod;
use brunt_engine::can_start;
use brunt_http::PhaseTimings;
use brunt_plan::ExecutionPlan;
use brunt_report::{
    EXIT_OK, EXIT_USAGE_ERROR, LoadReport, ThresholdExpr, compare_reports, evaluate_thresholds,
    format_comparison_text, format_summary,
};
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
        Some("compare") => run_compare(&args[1..]),
        Some(cmd @ ("send" | "load" | "check")) => {
            // Wire workspace crates during early scaffold phase.
            let _ = (
                HttpMethod::Get,
                PhaseTimings::default(),
                DashboardHeader {
                    scenario: String::new(),
                    counts: Default::default(),
                },
            );
            let dummy = ExecutionPlan::default();
            if let Some(counts) = can_start(&dummy) {
                eprintln!(
                    "brunt {cmd}: not yet implemented ({})",
                    format_summary(counts)
                );
            } else {
                eprintln!("brunt {cmd}: not yet implemented");
            }
            ExitCode::from(EXIT_USAGE_ERROR)
        }
        Some(other) => {
            eprintln!("error: unknown command '{other}'\n");
            print_usage();
            ExitCode::from(EXIT_USAGE_ERROR)
        }
    }
}

fn run_compare(args: &[String]) -> ExitCode {
    let mut json_output = false;
    let mut fail_if_raw: Vec<String> = Vec::new();
    let mut positional: Vec<PathBuf> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-h" | "--help" => {
                print_compare_usage();
                return ExitCode::from(EXIT_OK);
            }
            "--json" => {
                json_output = true;
                i += 1;
            }
            "--fail-if" => {
                let Some(expr) = args.get(i + 1) else {
                    eprintln!("error: `--fail-if` requires an expression\n");
                    print_compare_usage();
                    return ExitCode::from(EXIT_USAGE_ERROR);
                };
                fail_if_raw.push(expr.clone());
                i += 2;
            }
            _ if arg.starts_with("--fail-if=") => {
                fail_if_raw.push(arg["--fail-if=".len()..].to_owned());
                i += 1;
            }
            _ if arg.starts_with('-') => {
                eprintln!("error: unknown option '{arg}' for `brunt compare`\n");
                print_compare_usage();
                return ExitCode::from(EXIT_USAGE_ERROR);
            }
            _ => {
                positional.push(PathBuf::from(arg));
                i += 1;
            }
        }
    }

    if positional.len() != 2 {
        eprintln!(
            "error: `brunt compare` expects exactly 2 report paths (<baseline.json> <current.json>)\n"
        );
        print_compare_usage();
        return ExitCode::from(EXIT_USAGE_ERROR);
    }

    let mut rules = Vec::with_capacity(fail_if_raw.len());
    for raw in &fail_if_raw {
        match ThresholdExpr::parse(raw) {
            Ok(expr) => rules.push(expr),
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::from(EXIT_USAGE_ERROR);
            }
        }
    }

    let baseline = match LoadReport::read_json_file(&positional[0]) {
        Ok(report) => report,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::from(EXIT_USAGE_ERROR);
        }
    };
    let current = match LoadReport::read_json_file(&positional[1]) {
        Ok(report) => report,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::from(EXIT_USAGE_ERROR);
        }
    };

    let mut comparison = compare_reports(&baseline, &current);
    let exit_code = if rules.is_empty() {
        EXIT_OK
    } else {
        match evaluate_thresholds(&rules, &current, Some(&baseline)) {
            Ok(gate) => {
                let code = gate.exit_code();
                comparison = comparison.with_thresholds(gate);
                code
            }
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::from(EXIT_USAGE_ERROR);
            }
        }
    };

    if json_output {
        match comparison.to_json_pretty() {
            Ok(json) => println!("{json}"),
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::from(EXIT_USAGE_ERROR);
            }
        }
    } else {
        print!("{}", format_comparison_text(&comparison));
    }

    ExitCode::from(exit_code)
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

fn print_compare_usage() {
    println!(
        "\
Compare two saved JSON benchmark reports.

USAGE:
    brunt compare <baseline.json> <current.json> [OPTIONS]

OPTIONS:
    --json               Emit structured JSON diff output
    --fail-if <EXPR>     Fail with exit code 1 if threshold matches (repeatable)
    -h, --help           Print help information"
    );
}
