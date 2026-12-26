use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::{
    ErrorCategory, LatencyReport, LoadReport, MetricsReport, ReportError, ThresholdReport,
    format_duration_ms, format_threshold_report,
};

const UNCHANGED_EPS: f64 = 1e-9;

/// Semantic interpretation of a metric change from baseline to current.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeDirection {
    Improved,
    Regressed,
    Unchanged,
    Neutral,
}

#[derive(Debug, Clone, Copy)]
enum Preference {
    LowerIsBetter,
    HigherIsBetter,
}

/// Difference between a baseline metric value and a current metric value.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MetricDelta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub absolute_delta: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent_delta: Option<f64>,
    pub direction: ChangeDirection,
}

impl MetricDelta {
    fn compute(baseline: Option<f64>, current: Option<f64>, pref: Preference) -> Self {
        match (baseline, current) {
            (Some(b), Some(c)) => {
                let abs = c - b;
                let pct = if b.abs() <= UNCHANGED_EPS {
                    if c.abs() <= UNCHANGED_EPS {
                        Some(0.0)
                    } else {
                        None
                    }
                } else {
                    Some((abs / b) * 100.0)
                };
                let direction = if abs.abs() <= UNCHANGED_EPS {
                    ChangeDirection::Unchanged
                } else {
                    match pref {
                        Preference::LowerIsBetter => {
                            if abs < 0.0 {
                                ChangeDirection::Improved
                            } else {
                                ChangeDirection::Regressed
                            }
                        }
                        Preference::HigherIsBetter => {
                            if abs > 0.0 {
                                ChangeDirection::Improved
                            } else {
                                ChangeDirection::Regressed
                            }
                        }
                    }
                };
                Self {
                    baseline: Some(b),
                    current: Some(c),
                    absolute_delta: Some(abs),
                    percent_delta: pct,
                    direction,
                }
            }
            (baseline, current) => Self {
                baseline,
                current,
                absolute_delta: None,
                percent_delta: None,
                direction: ChangeDirection::Neutral,
            },
        }
    }
}

/// Integer count difference between baseline and current.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountDelta {
    pub baseline: u64,
    pub current: u64,
    pub delta: i64,
}

impl CountDelta {
    fn new(baseline: u64, current: u64) -> Self {
        let delta = if current >= baseline {
            i64::try_from(current - baseline).unwrap_or(i64::MAX)
        } else {
            let diff = baseline - current;
            i64::try_from(diff).map(|d| -d).unwrap_or(i64::MIN)
        };
        Self {
            baseline,
            current,
            delta,
        }
    }
}

/// Per-percentile latency comparison in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LatencyComparison {
    pub min: MetricDelta,
    pub mean: MetricDelta,
    pub p50: MetricDelta,
    pub p90: MetricDelta,
    pub p95: MetricDelta,
    pub p99: MetricDelta,
    pub p99_9: MetricDelta,
    pub max: MetricDelta,
}

impl LatencyComparison {
    fn compare(baseline: Option<&LatencyReport>, current: Option<&LatencyReport>) -> Self {
        let field = |extract: fn(&LatencyReport) -> f64| {
            MetricDelta::compute(
                baseline.map(extract),
                current.map(extract),
                Preference::LowerIsBetter,
            )
        };
        Self {
            min: field(|l| l.min),
            mean: field(|l| l.mean),
            p50: field(|l| l.p50),
            p90: field(|l| l.p90),
            p95: field(|l| l.p95),
            p99: field(|l| l.p99),
            p99_9: field(|l| l.p99_9),
            max: field(|l| l.max),
        }
    }
}

/// Comparison of all metrics for either the overall summary or a single step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricsComparison {
    pub rps: MetricDelta,
    pub ok_rps: MetricDelta,
    pub error_rate_pct: MetricDelta,
    pub total: CountDelta,
    pub ok: CountDelta,
    pub failed: CountDelta,
    pub latency_ms: LatencyComparison,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub errors: BTreeMap<ErrorCategory, CountDelta>,
}

impl MetricsComparison {
    fn compare(baseline: Option<&MetricsReport>, current: Option<&MetricsReport>) -> Self {
        let rps = MetricDelta::compute(
            baseline.map(|m| m.rps),
            current.map(|m| m.rps),
            Preference::HigherIsBetter,
        );
        let ok_rps = MetricDelta::compute(
            baseline.map(|m| m.ok_rps),
            current.map(|m| m.ok_rps),
            Preference::HigherIsBetter,
        );
        let error_rate_pct = MetricDelta::compute(
            baseline.map(|m| m.requests.error_rate_pct),
            current.map(|m| m.requests.error_rate_pct),
            Preference::LowerIsBetter,
        );
        let total = CountDelta::new(
            baseline.map_or(0, |m| m.requests.total),
            current.map_or(0, |m| m.requests.total),
        );
        let ok = CountDelta::new(
            baseline.map_or(0, |m| m.requests.ok),
            current.map_or(0, |m| m.requests.ok),
        );
        let failed = CountDelta::new(
            baseline.map_or(0, |m| m.requests.failed),
            current.map_or(0, |m| m.requests.failed),
        );
        let latency_ms = LatencyComparison::compare(
            baseline.and_then(|m| m.latency_ms.as_ref()),
            current.and_then(|m| m.latency_ms.as_ref()),
        );

        let mut categories = BTreeSet::new();
        if let Some(b) = baseline {
            categories.extend(b.errors.keys().copied());
        }
        if let Some(c) = current {
            categories.extend(c.errors.keys().copied());
        }
        let errors = categories
            .into_iter()
            .map(|cat| {
                let b_count = baseline
                    .and_then(|m| m.errors.get(&cat))
                    .copied()
                    .unwrap_or(0);
                let c_count = current
                    .and_then(|m| m.errors.get(&cat))
                    .copied()
                    .unwrap_or(0);
                (cat, CountDelta::new(b_count, c_count))
            })
            .collect();

        Self {
            rps,
            ok_rps,
            error_rate_pct,
            total,
            ok,
            failed,
            latency_ms,
            errors,
        }
    }
}

/// Presence of a step across baseline and current runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepChangeStatus {
    Matched,
    Added,
    Removed,
}

/// Comparison entry for a single named step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepComparison {
    pub name: String,
    pub status: StepChangeStatus,
    pub comparison: MetricsComparison,
}

/// Structured diff between a baseline and current [`LoadReport`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportComparison {
    pub baseline_target: String,
    pub current_target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_timestamp: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_timestamp: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
    pub summary: MetricsComparison,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<StepComparison>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thresholds: Option<ThresholdReport>,
}

impl ReportComparison {
    /// Attaches evaluated `--fail-if` threshold results to this comparison.
    pub fn with_thresholds(mut self, thresholds: ThresholdReport) -> Self {
        self.thresholds = Some(thresholds);
        self
    }

    /// Serializes this comparison as pretty-printed JSON.
    pub fn to_json_pretty(&self) -> Result<String, ReportError> {
        serde_json::to_string_pretty(self).map_err(|source| ReportError::Json {
            context: "serializing report comparison".to_owned(),
            source,
        })
    }
}

/// Compares a `current` load report against a saved `baseline` report.
pub fn compare_reports(baseline: &LoadReport, current: &LoadReport) -> ReportComparison {
    let mut notices = Vec::new();
    if baseline.client_bottleneck {
        notices.push(
            "baseline report recorded a client bottleneck; comparison may be skewed".to_owned(),
        );
    }
    if current.client_bottleneck {
        notices.push(
            "current report recorded a client bottleneck; comparison may be skewed".to_owned(),
        );
    }
    if baseline.config.load_model != current.config.load_model {
        notices.push(format!(
            "load model changed: `{}` -> `{}`",
            baseline.config.load_model, current.config.load_model
        ));
    }
    if baseline.config.environment != current.config.environment {
        notices.push(format!(
            "environment changed: `{}` -> `{}`",
            baseline.config.environment.as_deref().unwrap_or("none"),
            current.config.environment.as_deref().unwrap_or("none"),
        ));
    }
    if baseline.config.configured_duration_ms != current.config.configured_duration_ms {
        notices.push(format!(
            "configured duration changed: {} -> {}",
            format_duration_ms(baseline.config.configured_duration_ms as f64),
            format_duration_ms(current.config.configured_duration_ms as f64),
        ));
    }

    let summary = MetricsComparison::compare(Some(&baseline.summary), Some(&current.summary));

    let current_by_name: HashMap<&str, &MetricsReport> = current
        .steps
        .iter()
        .map(|step| (step.name.as_str(), &step.metrics))
        .collect();
    let mut seen = BTreeSet::new();
    let mut steps = Vec::new();

    for b_step in &baseline.steps {
        seen.insert(b_step.name.as_str());
        if let Some(c_metrics) = current_by_name.get(b_step.name.as_str()) {
            steps.push(StepComparison {
                name: b_step.name.clone(),
                status: StepChangeStatus::Matched,
                comparison: MetricsComparison::compare(Some(&b_step.metrics), Some(c_metrics)),
            });
        } else {
            steps.push(StepComparison {
                name: b_step.name.clone(),
                status: StepChangeStatus::Removed,
                comparison: MetricsComparison::compare(Some(&b_step.metrics), None),
            });
        }
    }
    for c_step in &current.steps {
        if !seen.contains(c_step.name.as_str()) {
            steps.push(StepComparison {
                name: c_step.name.clone(),
                status: StepChangeStatus::Added,
                comparison: MetricsComparison::compare(None, Some(&c_step.metrics)),
            });
        }
    }

    ReportComparison {
        baseline_target: baseline.config.target.clone(),
        current_target: current.config.target.clone(),
        baseline_timestamp: baseline.timestamp.clone(),
        current_timestamp: current.timestamp.clone(),
        notices,
        summary,
        steps,
        thresholds: None,
    }
}

/// Formats a [`ReportComparison`] as an aligned plain-text diff table.
pub fn format_comparison_text(comparison: &ReportComparison) -> String {
    let mut out = String::new();
    if comparison.baseline_target == comparison.current_target {
        let _ = writeln!(out, "Comparison: {}", comparison.current_target);
    } else {
        let _ = writeln!(
            out,
            "Comparison: {} -> {}",
            comparison.baseline_target, comparison.current_target
        );
    }

    if !comparison.notices.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "Notices:");
        for notice in &comparison.notices {
            let _ = writeln!(out, "  - {notice}");
        }
    }

    out.push('\n');
    let _ = writeln!(
        out,
        "{:<12}  {:>12}  {:>12}  Delta",
        "Metric", "Baseline", "Current"
    );
    write_rate_row(&mut out, "rps", &comparison.summary.rps);
    write_rate_row(&mut out, "ok_rps", &comparison.summary.ok_rps);
    write_percent_row(&mut out, "error_rate", &comparison.summary.error_rate_pct);
    write_count_row(&mut out, "ok", comparison.summary.ok);
    write_count_row(&mut out, "failed", comparison.summary.failed);
    write_latency_row(&mut out, "min", &comparison.summary.latency_ms.min);
    write_latency_row(&mut out, "mean", &comparison.summary.latency_ms.mean);
    write_latency_row(&mut out, "p50", &comparison.summary.latency_ms.p50);
    write_latency_row(&mut out, "p90", &comparison.summary.latency_ms.p90);
    write_latency_row(&mut out, "p95", &comparison.summary.latency_ms.p95);
    write_latency_row(&mut out, "p99", &comparison.summary.latency_ms.p99);
    write_latency_row(&mut out, "p99.9", &comparison.summary.latency_ms.p99_9);
    write_latency_row(&mut out, "max", &comparison.summary.latency_ms.max);

    if !comparison.summary.errors.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "Errors:");
        for (category, delta) in &comparison.summary.errors {
            let _ = writeln!(
                out,
                "  {:<12}  {:>10} -> {:<10} ({:+})",
                category.as_str(),
                delta.baseline,
                delta.current,
                delta.delta
            );
        }
    }

    if !comparison.steps.is_empty() {
        out.push('\n');
        let name_width = comparison
            .steps
            .iter()
            .map(|s| s.name.len())
            .max()
            .unwrap_or(4)
            .max(4);
        let _ = writeln!(
            out,
            "{:<width$}  {:>8}  {:>18}  {:>22}  {:>12}",
            "Step",
            "Status",
            "p99",
            "p99 Delta",
            "Failed",
            width = name_width
        );
        for step in &comparison.steps {
            let status = match step.status {
                StepChangeStatus::Matched => "matched",
                StepChangeStatus::Added => "added",
                StepChangeStatus::Removed => "removed",
            };
            let p99_pair = format!(
                "{} -> {}",
                format_opt_ms(step.comparison.latency_ms.p99.baseline),
                format_opt_ms(step.comparison.latency_ms.p99.current),
            );
            let p99_delta = format_ms_delta(&step.comparison.latency_ms.p99);
            let failed = format!(
                "{} -> {}",
                step.comparison.failed.baseline, step.comparison.failed.current
            );
            let _ = writeln!(
                out,
                "{:<width$}  {:>8}  {:>18}  {:>22}  {:>12}",
                step.name,
                status,
                p99_pair,
                p99_delta,
                failed,
                width = name_width
            );
        }
    }

    if let Some(thresholds) = &comparison.thresholds {
        if !thresholds.results.is_empty() {
            out.push('\n');
            out.push_str(&format_threshold_report(thresholds));
        }
    }

    out
}

fn write_rate_row(out: &mut String, label: &str, delta: &MetricDelta) {
    let b = delta
        .baseline
        .map_or_else(|| "n/a".to_owned(), |v| format!("{v:.1}/s"));
    let c = delta
        .current
        .map_or_else(|| "n/a".to_owned(), |v| format!("{v:.1}/s"));
    let d = match delta.absolute_delta {
        Some(abs) => format_with_pct(format!("{abs:+.1}/s"), delta.percent_delta),
        None => "n/a".to_owned(),
    };
    let _ = writeln!(out, "{label:<12}  {b:>12}  {c:>12}  {d}");
}

fn write_percent_row(out: &mut String, label: &str, delta: &MetricDelta) {
    let b = delta
        .baseline
        .map_or_else(|| "n/a".to_owned(), |v| format!("{v:.2}%"));
    let c = delta
        .current
        .map_or_else(|| "n/a".to_owned(), |v| format!("{v:.2}%"));
    let d = match delta.absolute_delta {
        Some(abs) => format_with_pct(format!("{abs:+.2}pp"), delta.percent_delta),
        None => "n/a".to_owned(),
    };
    let _ = writeln!(out, "{label:<12}  {b:>12}  {c:>12}  {d}");
}

fn write_count_row(out: &mut String, label: &str, delta: CountDelta) {
    let _ = writeln!(
        out,
        "{label:<12}  {:>12}  {:>12}  {:+}",
        delta.baseline, delta.current, delta.delta
    );
}

fn write_latency_row(out: &mut String, label: &str, delta: &MetricDelta) {
    let b = format_opt_ms(delta.baseline);
    let c = format_opt_ms(delta.current);
    let d = format_ms_delta(delta);
    let _ = writeln!(out, "{label:<12}  {b:>12}  {c:>12}  {d}");
}

fn format_opt_ms(value: Option<f64>) -> String {
    value.map_or_else(|| "n/a".to_owned(), format_duration_ms)
}

fn format_ms_delta(delta: &MetricDelta) -> String {
    match delta.absolute_delta {
        Some(abs) => {
            let signed = if abs > 0.0 {
                format!("+{}", format_duration_ms(abs))
            } else if abs < 0.0 {
                format_duration_ms(abs)
            } else {
                "0ms".to_owned()
            };
            format_with_pct(signed, delta.percent_delta)
        }
        None => "n/a".to_owned(),
    }
}

fn format_with_pct(abs_str: String, pct: Option<f64>) -> String {
    match pct {
        Some(p) => format!("{abs_str} ({p:+.1}%)"),
        None => abs_str,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use brunt_stats::{ErrorKind, Stats};

    use super::*;
    use crate::{LoadModelReport, RunConfigReport};

    fn make_report(env: &str, base_ms: u64, failures: usize, steps: &[(&str, u64)]) -> LoadReport {
        let mut summary = Stats::default();
        let mut step_stats = Vec::new();
        for (name, ms) in steps {
            let mut s = Stats::default();
            for i in 1..=50 {
                let d = Duration::from_millis(*ms + i);
                s.record_success(d);
                summary.record_success(d);
            }
            step_stats.push((*name, s));
        }
        if steps.is_empty() {
            for i in 1..=100 {
                summary.record_success(Duration::from_millis(base_ms + i));
            }
        }
        for _ in 0..failures {
            summary.record_failure(ErrorKind::Timeout);
        }
        let step_refs: Vec<(&str, &Stats)> = step_stats.iter().map(|(n, s)| (*n, s)).collect();
        LoadReport::from_stats(
            RunConfigReport {
                target: "checkout".to_owned(),
                scenario: Some("checkout".to_owned()),
                environment: Some(env.to_owned()),
                load_model: LoadModelReport::FixedConcurrency { vus: 20 },
                configured_duration_ms: 60_000,
                warmup_ms: 5_000,
                elapsed_ms: 10_000,
            },
            &summary,
            &step_refs,
        )
    }

    #[test]
    fn computes_summary_step_and_notice_diffs() {
        let baseline = make_report("staging", 10, 0, &[("cart.yml", 10), ("old.yml", 20)]);
        let current = make_report("prod", 20, 2, &[("cart.yml", 30), ("new.yml", 15)])
            .with_client_bottleneck("CPU saturated");

        let diff = compare_reports(&baseline, &current);
        assert_eq!(diff.notices.len(), 2);
        assert!(diff.notices[0].contains("client bottleneck"));
        assert!(diff.notices[1].contains("environment changed"));

        assert_eq!(diff.summary.failed, CountDelta::new(0, 2));
        assert_eq!(
            diff.summary.error_rate_pct.direction,
            ChangeDirection::Regressed
        );
        assert_eq!(diff.summary.error_rate_pct.percent_delta, None);
        assert_eq!(
            diff.summary.latency_ms.p99.direction,
            ChangeDirection::Regressed
        );

        assert_eq!(diff.steps.len(), 3);
        assert_eq!(diff.steps[0].name, "cart.yml");
        assert_eq!(diff.steps[0].status, StepChangeStatus::Matched);
        assert_eq!(diff.steps[1].name, "old.yml");
        assert_eq!(diff.steps[1].status, StepChangeStatus::Removed);
        assert_eq!(diff.steps[2].name, "new.yml");
        assert_eq!(diff.steps[2].status, StepChangeStatus::Added);

        let text = format_comparison_text(&diff);
        assert!(text.contains("Notices:"));
        assert!(text.contains("p99"));
        assert!(text.contains("cart.yml"));
        assert!(text.contains("removed"));
        assert!(text.contains("added"));

        let json = diff.to_json_pretty().unwrap();
        assert!(json.contains("\"regressed\""));
    }

    #[test]
    fn recognizes_improvements_and_unchanged_metrics() {
        let baseline = make_report("staging", 50, 5, &[]);
        let current = make_report("staging", 20, 0, &[]);
        let diff = compare_reports(&baseline, &current);
        assert!(diff.notices.is_empty());
        assert_eq!(
            diff.summary.latency_ms.p99.direction,
            ChangeDirection::Improved
        );
        assert_eq!(
            diff.summary.error_rate_pct.direction,
            ChangeDirection::Improved
        );

        let same = compare_reports(&baseline, &baseline);
        assert_eq!(
            same.summary.latency_ms.p99.direction,
            ChangeDirection::Unchanged
        );
        assert_eq!(same.summary.rps.direction, ChangeDirection::Unchanged);
    }
}
