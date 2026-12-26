use std::process::ExitCode;

use brunt_report::{
    EXIT_OK, EXIT_USAGE_ERROR, LoadReport, ThresholdExpr, compare_reports, evaluate_thresholds,
    format_comparison_text,
};

use crate::cli::CompareArgs;

pub fn run(args: CompareArgs) -> ExitCode {
    let mut rules = Vec::with_capacity(args.fail_if.len());
    for raw in &args.fail_if {
        match ThresholdExpr::parse(raw) {
            Ok(expr) => rules.push(expr),
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::from(EXIT_USAGE_ERROR);
            }
        }
    }

    let baseline = match LoadReport::read_json_file(&args.baseline) {
        Ok(report) => report,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::from(EXIT_USAGE_ERROR);
        }
    };
    let current = match LoadReport::read_json_file(&args.current) {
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

    if args.json {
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
