use std::env;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use brunt_collection::{HttpMethod, RequestSpec, load_collection, load_request_file, parse_curl};
use brunt_engine::{LoadConfig, LoadHandle, LoadModel, LoadResult, LoadTest};
use brunt_http::HttpVersion;
use brunt_plan::{
    ExecutionPlan, PlanOptions, compile_collection, compile_loaded_request, compile_request,
    compile_scenario,
};
use brunt_report::{
    EXIT_OK, EXIT_USAGE_ERROR, LoadModelReport, LoadReport, RunConfigReport, ThresholdEvaluation,
    ThresholdExpr, ThresholdStatus, compare_reports, evaluate_thresholds, format_comparison_text,
    format_text_report, format_threshold_report,
};
use brunt_tui::{Options, Reload, Verdict};
use tokio::runtime::Runtime;

use crate::check::detect_legacy_bru_message;
use crate::cli::LoadArgs;
use crate::redact::Redactor;
use crate::send::{is_curl_command, is_http_url};

const DEFAULT_VUS: usize = 10;
/// A fixed rate needs a free virtual user whenever a request is due.
const DEFAULT_MAX_VUS: usize = 100;
const DEFAULT_DURATION: Duration = Duration::from_secs(30);

pub fn run(args: LoadArgs) -> ExitCode {
    match try_run(&args) {
        Ok(code) => ExitCode::from(code),
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::from(EXIT_USAGE_ERROR)
        }
    }
}

fn try_run(args: &LoadArgs) -> Result<u8, String> {
    validate_args(args)?;
    let (plan, mut warnings) = build_plan(args)?;
    warnings.extend(plan.warnings.iter().map(ToString::to_string));
    // Everything that can be wrong is checked before the first request.
    let baseline = args
        .baseline
        .as_ref()
        .map(LoadReport::read_json_file)
        .transpose()
        .map_err(|err| err.to_string())?;
    let rules = threshold_rules(args, &plan, &mut warnings)?;
    let config = load_config(args, &plan);
    let environment = plan.env_name.clone();
    let target = display_target(args, &plan);
    let test = LoadTest::new(plan, config.clone()).map_err(|err| err.to_string())?;
    let runtime = Runtime::new().map_err(|err| format!("could not start: {err}"))?;
    for warning in &warnings {
        eprintln!("warning: {warning}");
    }

    let measure = |result: &LoadResult| {
        let (target, environment) = (target.clone(), environment.clone());
        measured(args, target, environment, &config, result)
    };
    let judge = |result: &LoadResult| match &rules[..] {
        [] => Vec::new(),
        rules => judge(rules, &measure(result), baseline.as_ref()),
    };
    let result = execute(args, &target, test, &config, &runtime, &judge)?;
    let report = with_details(measure(&result), &config, &result);
    if let Some(output_path) = &args.output {
        report
            .write_json_file(output_path)
            .map_err(|err| err.to_string())?;
    }
    let thresholds =
        evaluate_thresholds(&rules, &report, baseline.as_ref()).map_err(|err| err.to_string())?;
    let code = if rules.is_empty() {
        EXIT_OK
    } else {
        thresholds.exit_code()
    };

    let verdict = match &baseline {
        Some(baseline) => {
            let mut comparison = compare_reports(baseline, &report);
            if !rules.is_empty() {
                comparison = comparison.with_thresholds(thresholds);
            }
            format_comparison_text(&comparison)
        }
        None => format_threshold_report(&thresholds),
    };
    if args.json {
        // Only the report goes to stdout, so that it can be saved as a baseline.
        let json = report.to_json_pretty().map_err(|err| err.to_string())?;
        println!("{json}");
        eprint!("{verdict}");
    } else {
        print!("{}", format_text_report(&report));
        if !verdict.is_empty() {
            print!("\n{verdict}");
        }
    }
    Ok(code)
}

/// Runs the test, with the dashboard if there is a terminal for it.
fn execute(
    args: &LoadArgs,
    target: &str,
    test: LoadTest,
    config: &LoadConfig,
    runtime: &Runtime,
    judge: &dyn Fn(&LoadResult) -> Vec<Verdict>,
) -> Result<LoadResult, String> {
    let title = args.scenario.as_deref().unwrap_or(target).to_owned();
    let interactive = !args.json && !is_ci() && brunt_tui::is_available();
    let handle = {
        let _guard = runtime.enter();
        test.start()
    };
    if interactive {
        let options = Options {
            title,
            reload: reload(args, config),
            judge,
        };
        brunt_tui::run(&handle, runtime.handle(), options)
            .map_err(|err| format!("could not show the dashboard: {err}"))?;
    } else {
        let seconds = (config.warmup + config.duration).as_secs_f64();
        eprintln!("Testing {title} for {seconds} s, press Ctrl-C to stop early");
        runtime.block_on(stop_on_interrupt(&handle));
    }
    runtime
        .block_on(handle.finish())
        .map_err(|err| err.to_string())
}

/// Some CI systems provide a terminal although nobody is watching.
fn is_ci() -> bool {
    env::var("CI").is_ok_and(|value| !matches!(&*value, "" | "0" | "false"))
}

/// Waits for the end of the test, which the first Ctrl-C brings forward.
/// Another one ends the process without a report.
async fn stop_on_interrupt(handle: &LoadHandle) {
    let ended = async {
        while !handle.is_finished() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::pin!(ended);
    tokio::select! {
        () = &mut ended => return,
        Ok(()) = tokio::signal::ctrl_c() => {}
    }
    handle.stop();
    eprintln!("Stopping, waiting for the last responses");
    tokio::select! {
        () = &mut ended => {}
        Ok(()) = tokio::signal::ctrl_c() => std::process::exit(130),
    }
}

/// Lets the dashboard send a request again after it was edited.
fn reload(args: &LoadArgs, config: &LoadConfig) -> Option<Reload> {
    if args.target.as_deref().is_some_and(is_inline) {
        return None;
    }
    let (args, config) = (args.clone(), config.clone());
    Some(Box::new(move || {
        let (plan, _) = build_plan(&args)?;
        LoadTest::new(plan, config.clone()).map_err(|err| err.to_string())
    }))
}

/// Whether `target` describes the request itself instead of naming a file.
fn is_inline(target: &str) -> bool {
    is_http_url(target.trim()) || is_curl_command(target.trim())
}

/// What the dashboard and the report call the target. An inline request goes by
/// its redacted name, because the rest of a `curl` command can contain secrets.
fn display_target(args: &LoadArgs, plan: &ExecutionPlan) -> String {
    let target = args.target.as_deref().unwrap_or(".");
    match plan.steps.first() {
        Some(step) if is_inline(target) => step.name().to_owned(),
        _ => target.to_owned(),
    }
}

/// Also returns warnings that are not part of the plan.
fn build_plan(args: &LoadArgs) -> Result<(ExecutionPlan, Vec<String>), String> {
    let mut options = PlanOptions::default();
    if let Some(env) = &args.env {
        options = options.with_env(env.clone());
    }
    for (name, value) in &args.vars {
        options = options.with_var(name.clone(), value.clone());
    }
    let target = args.target.as_deref().unwrap_or(".").trim();
    let path = Path::new(target);
    if args.scenario.is_some() && !path.is_dir() {
        return Err(format!(
            "`--scenario` needs a collection directory, which `{target}` is not"
        ));
    }

    if is_inline(target) {
        let redactor = Redactor::new(!args.show_secrets, Vec::new());
        let redact = |message: String| redactor.redact_text(&message);
        let (mut request, warnings) = if is_curl_command(target) {
            let parsed = parse_curl(target).map_err(|err| redact(err.to_string()))?;
            (parsed.request, parsed.warnings)
        } else {
            let request = RequestSpec::new(target, HttpMethod::Get, target);
            (request, Vec::new())
        };
        // The name ends up in reports, which are often saved and shared.
        let url = redactor.redact_url(&request.url);
        request.name = format!("{} {url}", request.method);
        let mut plan =
            compile_request(&request, None, &options).map_err(|err| redact(err.to_string()))?;
        apply_step_overrides(&mut plan, args);
        let warnings = warnings.iter().map(|warning| redact(warning.to_string()));
        return Ok((plan, warnings.collect()));
    }

    if !path.exists() {
        return Err(format!("`{target}` does not exist"));
    }
    if let Some(message) = detect_legacy_bru_message(path) {
        return Err(message);
    }
    let plan = if path.is_dir() {
        let collection = load_collection(path).map_err(|err| err.to_string())?;
        match &args.scenario {
            Some(scenario) => compile_scenario(&collection, scenario, &options),
            None => compile_collection(&collection, &options),
        }
    } else {
        let request = load_request_file(path).map_err(|err| err.to_string())?;
        compile_loaded_request(&request, &options)
    };
    let mut plan = plan.map_err(|err| err.to_string())?;
    apply_step_overrides(&mut plan, args);
    Ok((plan, Vec::new()))
}

fn validate_args(args: &LoadArgs) -> Result<(), String> {
    if args.timeout.is_some_and(|d| d.is_zero()) {
        return Err("`--timeout` must be greater than zero".into());
    }
    if args.connect_timeout.is_some_and(|d| d.is_zero()) {
        return Err("`--connect-timeout` must be greater than zero".into());
    }
    if let Some(output_path) = &args.output {
        if output_path.is_dir() {
            return Err(format!(
                "`--output` path `{}` is a directory",
                output_path.display()
            ));
        }
        if let Some(parent) = output_path.parent() {
            if !parent.as_os_str().is_empty() && !parent.is_dir() {
                return Err(format!(
                    "parent directory `{}` for `--output` does not exist",
                    parent.display()
                ));
            }
        }
    }
    Ok(())
}

/// Explicit CLI transport flags take precedence over per-request YAML settings.
fn apply_step_overrides(plan: &mut ExecutionPlan, args: &LoadArgs) {
    for step in plan.setup.iter_mut().chain(plan.steps.iter_mut()) {
        if args.timeout.is_some() {
            step.spec.settings.timeout_ms = None;
        }
        if args.max_redirects.is_some() {
            step.spec.settings.follow_redirects = None;
            step.spec.settings.max_redirects = None;
        }
    }
}

/// Rules from the command line and from the scenario.
fn threshold_rules(
    args: &LoadArgs,
    plan: &ExecutionPlan,
    warnings: &mut Vec<String>,
) -> Result<Vec<ThresholdExpr>, String> {
    let parse = |rule: &String| ThresholdExpr::parse(rule).map_err(|err| err.to_string());
    let lacks_baseline = |rule: &ThresholdExpr| rule.requires_baseline() && args.baseline.is_none();
    let mut rules = Vec::new();
    for rule in &args.fail_if {
        let rule = parse(rule)?;
        if lacks_baseline(&rule) {
            return Err(format!("`--fail-if '{}'` needs `--baseline`", rule.raw));
        }
        rules.push(rule);
    }
    for rule in &plan.fail_if {
        let rule = parse(rule)?;
        if lacks_baseline(&rule) {
            // Not an error, or the first baseline could not be recorded.
            warnings.push(format!(
                "the rule `{}` of the scenario is not checked without `--baseline`",
                rule.raw
            ));
        } else {
            rules.push(rule);
        }
    }
    Ok(rules)
}

/// Options take precedence over the scenario.
fn load_config(args: &LoadArgs, plan: &ExecutionPlan) -> LoadConfig {
    let profile = plan.load.clone().unwrap_or_default();
    let model = match args.rate.or(profile.rate) {
        Some(rps) => LoadModel::FixedRate {
            rps,
            // The users of a scenario with fixed concurrency are not a limit
            // that was chosen for a rate.
            max_vus: args
                .vus
                .or_else(|| profile.rate.and(profile.vus))
                .unwrap_or(DEFAULT_MAX_VUS),
        },
        None => LoadModel::FixedConcurrency {
            vus: args.vus.or(profile.vus).unwrap_or(DEFAULT_VUS),
        },
    };
    let duration = args.duration.or(profile.duration);
    let mut config = LoadConfig::new(model, duration.unwrap_or(DEFAULT_DURATION));
    config.warmup = args.warmup.or(profile.warmup).unwrap_or_default();
    config.correct_coordinated_omission = !args.no_coordinated_omission;
    config.redact = !args.show_secrets;
    config.client.version = if args.http1 {
        HttpVersion::Http1
    } else if args.http2 {
        HttpVersion::Http2
    } else {
        HttpVersion::Auto
    };
    if let Some(timeout) = args.timeout {
        config.client.timeout = timeout;
    }
    if let Some(connect_timeout) = args.connect_timeout {
        config.client.connect_timeout = connect_timeout;
    }
    if let Some(max_redirects) = args.max_redirects {
        config.client.max_redirects = max_redirects;
    }
    config.client.allow_hosts = Some(args.allow_hosts.clone());
    config
}

/// Checks the rules during a test like after it.
fn judge(
    rules: &[ThresholdExpr],
    report: &LoadReport,
    baseline: Option<&LoadReport>,
) -> Vec<Verdict> {
    // Fails only for rules that lack their baseline, which are sorted out before
    // the test.
    let Ok(thresholds) = evaluate_thresholds(rules, report, baseline) else {
        return Vec::new();
    };
    let started = report.config.elapsed_ms > 0;
    let verdict = |rule: ThresholdEvaluation| Verdict {
        passed: match rule.status {
            ThresholdStatus::Unavailable { .. } => None,
            _ => started.then(|| rule.passed()),
        },
        rule: rule.expression,
        details: rule.message,
    };
    thresholds.results.into_iter().map(verdict).collect()
}

/// The part of the report that the rules are about.
fn measured(
    args: &LoadArgs,
    target: String,
    environment: Option<String>,
    config: &LoadConfig,
    result: &LoadResult,
) -> LoadReport {
    let millis = |time: Duration| u64::try_from(time.as_millis()).unwrap_or(u64::MAX);
    let run = RunConfigReport {
        target,
        scenario: args.scenario.clone(),
        environment,
        load_model: match config.model {
            LoadModel::FixedConcurrency { vus } => LoadModelReport::FixedConcurrency { vus },
            LoadModel::FixedRate { rps, max_vus } => LoadModelReport::FixedRate {
                rps,
                max_vus,
                coordinated_omission_corrected: config.correct_coordinated_omission,
            },
        },
        configured_duration_ms: millis(config.duration),
        warmup_ms: millis(config.warmup),
        elapsed_ms: millis(result.elapsed),
    };
    let steps: Vec<_> = result
        .steps
        .iter()
        .map(|step| (&*step.name, &step.stats))
        .collect();
    LoadReport::from_stats(run, &result.summary(), &steps)
}

fn with_details(report: LoadReport, config: &LoadConfig, result: &LoadResult) -> LoadReport {
    let mut report = report
        .with_now_timestamp()
        .with_failure_samples(&result.failures);
    if let Some(warning) = &result.client_bottleneck {
        report = report.with_client_bottleneck(warning.clone());
    }
    for warning in &result.warnings {
        report = report.with_warning(warning.clone());
    }
    if result.elapsed < config.duration {
        report = report.with_warning("the test was stopped before its configured end");
    }
    report
}

#[cfg(test)]
mod tests {
    use brunt_stats::{ErrorKind, Stats};

    use super::*;

    #[test]
    fn rules_are_judged_as_soon_as_there_is_something_to_compare() {
        let rules = ["p99 > 300ms", "error_rate > 1%"].map(|r| ThresholdExpr::parse(r).unwrap());
        let judge = |stats: &Stats, elapsed_ms| {
            let run = RunConfigReport {
                target: "list.yml".into(),
                scenario: None,
                environment: None,
                load_model: LoadModelReport::FixedConcurrency { vus: 1 },
                configured_duration_ms: 1000,
                warmup_ms: 0,
                elapsed_ms,
            };
            let verdicts = judge(&rules, &LoadReport::from_stats(run, stats, &[]), None);
            verdicts.into_iter().map(|v| v.passed).collect::<Vec<_>>()
        };
        let mut stats = Stats::default();
        assert_eq!(judge(&stats, 0), [None, None]);
        stats.record_failure(ErrorKind::Timeout);
        assert_eq!(judge(&stats, 100), [None, Some(false)]);
        stats.record_success(Duration::from_millis(20));
        assert_eq!(judge(&stats, 200), [Some(true), Some(false)]);
    }
}
