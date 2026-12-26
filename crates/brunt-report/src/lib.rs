//! Human-readable text and JSON reporting, baseline comparison, and
//! `--fail-if` CI exit-code evaluation.
//!
//! ```
//! use std::time::Duration;
//! use brunt_report::{
//!     LoadModelReport, LoadReport, RunConfigReport, ThresholdExpr, evaluate_thresholds,
//! };
//! use brunt_stats::Stats;
//!
//! let mut stats = Stats::default();
//! stats.record_success(Duration::from_millis(45));
//!
//! let report = LoadReport::from_stats(
//!     RunConfigReport {
//!         target: "users/list.yml".into(),
//!         scenario: None,
//!         environment: Some("staging".into()),
//!         load_model: LoadModelReport::FixedConcurrency { vus: 10 },
//!         configured_duration_ms: 10_000,
//!         warmup_ms: 1_000,
//!         elapsed_ms: 10_000,
//!     },
//!     &stats,
//!     &[],
//! );
//!
//! let rules = [ThresholdExpr::parse("p99 > 300ms").unwrap()];
//! let gate = evaluate_thresholds(&rules, &report, None).unwrap();
//! assert!(gate.passed());
//! assert_eq!(gate.exit_code(), brunt_report::EXIT_OK);
//! ```

mod compare;
mod error;
mod report;
mod threshold;

use brunt_stats::SummaryCounts;

pub use compare::{
    ChangeDirection, CountDelta, LatencyComparison, MetricDelta, MetricsComparison,
    ReportComparison, StepChangeStatus, StepComparison, compare_reports, format_comparison_text,
};
pub use error::ReportError;
pub use report::{
    BodySampleReport, ErrorCategory, FailureSampleReport, LatencyReport, LoadModelReport,
    LoadReport, MetricsReport, REPORT_SCHEMA_VERSION, RequestCountsReport, RequestSampleReport,
    ResponseSampleReport, RunConfigReport, StepReport, format_duration_ms, format_text_report,
};
pub use threshold::{
    CompareOp, MetricKind, MetricSelector, ThresholdEvaluation, ThresholdExpr, ThresholdReport,
    ThresholdStatus, ThresholdTarget, evaluate_thresholds, format_threshold_report,
};

/// Process exit code when a run and all `--fail-if` checks succeed.
pub const EXIT_OK: u8 = 0;
/// Process exit code when one or more `--fail-if` threshold rules fail.
pub const EXIT_THRESHOLD_FAILED: u8 = 1;
/// Process exit code for invalid CLI arguments, expressions, or report files.
pub const EXIT_USAGE_ERROR: u8 = 2;

/// Formats a compact single-line summary for non-TTY output.
pub fn format_summary(counts: SummaryCounts) -> String {
    format!("ok={} failed={}", counts.ok, counts.failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_summary_line() {
        let out = format_summary(SummaryCounts { ok: 42, failed: 1 });
        assert_eq!(out, "ok=42 failed=1");
    }
}
