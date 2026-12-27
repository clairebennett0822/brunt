use std::fmt::Write as _;
use std::path::Path;
use std::process::ExitCode;

use brunt_collection::{load_collection, load_request_file};
use brunt_plan::{
    CheckReport, Diagnostic, DiagnosticSeverity, PlanOptions, RequestStatus, check_collection,
    check_loaded_request, check_scenario,
};
use brunt_report::{EXIT_OK, EXIT_THRESHOLD_FAILED, EXIT_USAGE_ERROR};
use serde::Serialize;

use crate::cli::CheckArgs;

#[derive(Debug, Serialize)]
struct CheckJsonOutput {
    target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    scenario: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    environment: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    available_environments: Vec<String>,
    ok: bool,
    summary: CheckSummaryJson,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    global_diagnostics: Vec<DiagnosticJson>,
    requests: Vec<RequestCheckJson>,
}

#[derive(Debug, Serialize)]
struct CheckSummaryJson {
    total: usize,
    loadable: usize,
    missing_variables: usize,
    unsupported: usize,
    loadable_pct: f64,
    lowered_scripts: usize,
    errors: usize,
    warnings: usize,
}

#[derive(Debug, Serialize)]
struct RequestCheckJson {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_path: Option<String>,
    status: &'static str,
    lowered_scripts: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    diagnostics: Vec<DiagnosticJson>,
}

#[derive(Debug, Serialize)]
struct DiagnosticJson {
    severity: &'static str,
    kind: String,
    file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<usize>,
    message: String,
}

pub fn run(args: CheckArgs) -> ExitCode {
    let path = &args.path;
    if !path.exists() {
        eprintln!("error: path `{}` does not exist", path.display());
        return ExitCode::from(EXIT_USAGE_ERROR);
    }

    if let Some(legacy_msg) = detect_legacy_bru_message(path) {
        eprintln!("error: {legacy_msg}");
        return ExitCode::from(EXIT_USAGE_ERROR);
    }

    let mut options = PlanOptions::default();
    if let Some(env) = &args.env {
        options = options.with_env(env.clone());
    }
    for (k, v) in &args.vars {
        options = options.with_var(k.clone(), v.clone());
    }

    let (report, available_envs, effective_env) = if path.is_dir() {
        let collection = match load_collection(path) {
            Ok(col) => col,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::from(EXIT_USAGE_ERROR);
            }
        };
        let available_envs = sorted_environment_names(&collection.environments);
        let effective_env = args.env.clone().or_else(|| {
            args.scenario.as_deref().and_then(|scenario| {
                collection
                    .brunt_config
                    .as_ref()?
                    .scenarios
                    .get(scenario)?
                    .env
                    .clone()
            })
        });
        let report = match args.scenario.as_deref() {
            Some(scenario) => check_scenario(&collection, scenario, &options),
            None => check_collection(&collection, &options),
        };
        (report, available_envs, effective_env)
    } else {
        if args.scenario.is_some() {
            eprintln!(
                "error: `--scenario` requires a collection directory containing `brunt.yml`, not a single request file"
            );
            return ExitCode::from(EXIT_USAGE_ERROR);
        }
        let loaded = match load_request_file(path) {
            Ok(req) => req,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::from(EXIT_USAGE_ERROR);
            }
        };
        let available_envs = sorted_environment_names(&loaded.environments);
        let report = check_loaded_request(&loaded, &options);
        (report, available_envs, args.env.clone())
    };

    if args.json {
        let json_output = build_json_output(path, &args, &report, &available_envs);
        match serde_json::to_string_pretty(&json_output) {
            Ok(json) => println!("{json}"),
            Err(err) => {
                eprintln!("error: failed to serialize check report: {err}");
                return ExitCode::from(EXIT_USAGE_ERROR);
            }
        }
    } else {
        print!(
            "{}",
            format_check_text(
                path,
                &args,
                &report,
                &available_envs,
                effective_env.as_deref()
            )
        );
    }

    if report.is_ok() {
        ExitCode::from(EXIT_OK)
    } else {
        ExitCode::from(EXIT_THRESHOLD_FAILED)
    }
}

pub fn detect_legacy_bru_message(path: &Path) -> Option<String> {
    if path.is_file() {
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("bru"))
        {
            return Some(format!(
                "`{}` is a legacy Bruno `.bru` file; brunt currently supports OpenCollection YAML (`opencollection.yml` / `.yml`). Export or migrate the collection to OpenCollection YAML in Bruno.",
                path.display()
            ));
        }
        return None;
    }

    let has_oc =
        path.join("opencollection.yml").is_file() || path.join("opencollection.yaml").is_file();
    if !has_oc && path.join("bruno.json").is_file() {
        return Some(format!(
            "`{}` contains `bruno.json` (legacy `.bru` format) without `opencollection.yml`; brunt currently supports OpenCollection YAML collections. Migrate the collection to OpenCollection YAML in Bruno.",
            path.display()
        ));
    }
    None
}

fn sorted_environment_names(
    envs: &std::collections::BTreeMap<String, brunt_collection::Environment>,
) -> Vec<String> {
    let mut names: Vec<String> = envs.values().map(|env| env.name.clone()).collect();
    names.sort();
    names.dedup();
    names
}

fn build_json_output(
    path: &Path,
    args: &CheckArgs,
    report: &CheckReport,
    available_envs: &[String],
) -> CheckJsonOutput {
    let total = report.requests.len();
    let loadable = report.loadable_count();
    let missing_variables = report.missing_variables_count();
    let unsupported = report.unsupported_count();
    let loadable_pct = if total == 0 {
        0.0
    } else {
        (loadable as f64 / total as f64) * 100.0
    };
    let lowered_scripts = report.requests.iter().map(|r| r.lowered_scripts).sum();

    CheckJsonOutput {
        target: path.display().to_string(),
        scenario: args.scenario.clone(),
        environment: args.env.clone(),
        available_environments: available_envs.to_vec(),
        ok: report.is_ok(),
        summary: CheckSummaryJson {
            total,
            loadable,
            missing_variables,
            unsupported,
            loadable_pct,
            lowered_scripts,
            errors: report.errors().len(),
            warnings: report.warnings().len(),
        },
        global_diagnostics: report.global_diagnostics.iter().map(diag_to_json).collect(),
        requests: report
            .requests
            .iter()
            .map(|r| RequestCheckJson {
                name: r.name.clone(),
                source_path: r.source_path.as_ref().map(|p| p.display().to_string()),
                status: match r.status {
                    RequestStatus::Loadable => "loadable",
                    RequestStatus::MissingVariables => "missing_variables",
                    RequestStatus::Unsupported => "unsupported",
                },
                lowered_scripts: r.lowered_scripts,
                diagnostics: r.diagnostics.iter().map(diag_to_json).collect(),
            })
            .collect(),
    }
}

fn diag_to_json(d: &Diagnostic) -> DiagnosticJson {
    DiagnosticJson {
        severity: match d.severity {
            DiagnosticSeverity::Error => "error",
            DiagnosticSeverity::Warning => "warning",
        },
        kind: d.kind.as_str().to_owned(),
        file: d.file.clone(),
        line: d.line,
        message: d.message.clone(),
    }
}

fn format_check_text(
    path: &Path,
    args: &CheckArgs,
    report: &CheckReport,
    available_envs: &[String],
    effective_env: Option<&str>,
) -> String {
    let mut out = String::new();
    let _ = write!(out, "Check: {}", path.display());
    if let Some(scenario) = &args.scenario {
        let _ = write!(out, " (scenario: {scenario})");
    }
    if let Some(env) = &args.env {
        let _ = write!(out, " [env: {env}]");
    }
    out.push('\n');

    if !report.global_diagnostics.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "Global diagnostics:");
        for diag in &report.global_diagnostics {
            let _ = writeln!(out, "  {diag}");
        }
    }

    if !report.requests.is_empty() {
        out.push('\n');
        for req in &report.requests {
            let tag = match req.status {
                RequestStatus::Loadable => "OK  ",
                RequestStatus::MissingVariables => "VARS",
                RequestStatus::Unsupported => "FAIL",
            };
            let _ = write!(out, "[{tag}] {}", req.name);
            if let Some(src) = &req.source_path {
                let display = src.strip_prefix(path).unwrap_or(src).display();
                let _ = write!(out, " ({display})");
            }
            if req.lowered_scripts > 0 {
                let _ = write!(
                    out,
                    " [lowered {} bru.setVar script(s)]",
                    req.lowered_scripts
                );
            }
            out.push('\n');

            for diag in &req.diagnostics {
                let _ = writeln!(out, "       {diag}");
            }
        }
    }

    let total = report.requests.len();
    let loadable = report.loadable_count();
    let missing_vars = report.missing_variables_count();
    let unsupported = report.unsupported_count();
    let pct = if total == 0 {
        0.0
    } else {
        (loadable as f64 / total as f64) * 100.0
    };
    let lowered: usize = report.requests.iter().map(|r| r.lowered_scripts).sum();
    let errors = report.errors().len();
    let warnings = report.warnings().len();

    out.push('\n');
    let _ = write!(
        out,
        "Summary: {loadable}/{total} loadable ({pct:.1}%), {missing_vars} missing vars, {unsupported} unsupported, {errors} error(s), {warnings} warning(s)"
    );
    if lowered > 0 {
        let _ = write!(out, ", {lowered} lowered script(s)");
    }
    out.push('\n');

    if missing_vars > 0 {
        if effective_env.is_none() && !available_envs.is_empty() {
            let _ = writeln!(
                out,
                "Hint: {missing_vars} request(s) only need local variable values. Try `--env <name>` (available: {}) or pass `--var KEY=VALUE`.",
                available_envs.join(", ")
            );
        } else {
            let _ = writeln!(
                out,
                "Hint: {missing_vars} request(s) only need local variable values. Pass them with `--var KEY=VALUE` or set referenced process environment variables."
            );
        }
    }

    out
}
