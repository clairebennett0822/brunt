use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use brunt_stats::{
    BodySample, ErrorKind, FailureSample, FailureSamples, RequestSample, ResponseSample, Stats,
};
use serde::{Deserialize, Serialize};

use crate::ReportError;

/// Current version of the JSON report schema emitted by [`LoadReport`].
pub const REPORT_SCHEMA_VERSION: u32 = 1;

fn default_true() -> bool {
    true
}

/// Load generation strategy recorded in a report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LoadModelReport {
    FixedConcurrency {
        vus: usize,
    },
    FixedRate {
        rps: u64,
        max_vus: usize,
        #[serde(default = "default_true")]
        coordinated_omission_corrected: bool,
    },
}

impl fmt::Display for LoadModelReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FixedConcurrency { vus } => write!(f, "{vus} VUs (fixed concurrency)"),
            Self::FixedRate {
                rps,
                max_vus,
                coordinated_omission_corrected,
            } => {
                if *coordinated_omission_corrected {
                    write!(f, "{rps} RPS (max {max_vus} VUs, CO-corrected)")
                } else {
                    write!(f, "{rps} RPS (max {max_vus} VUs, uncorrected)")
                }
            }
        }
    }
}

/// Execution configuration captured alongside a load test result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunConfigReport {
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenario: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    pub load_model: LoadModelReport,
    pub configured_duration_ms: u64,
    #[serde(default)]
    pub warmup_ms: u64,
    pub elapsed_ms: u64,
}

impl RunConfigReport {
    /// Returns the actual measured run duration (excluding setup and warmup).
    pub fn elapsed(&self) -> Duration {
        Duration::from_millis(self.elapsed_ms)
    }
}

/// Serializable error category matching [`brunt_stats::ErrorKind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCategory {
    Timeout,
    Connect,
    Tls,
    Protocol,
    HttpStatus,
    Assertion,
}

impl ErrorCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Connect => "connect",
            Self::Tls => "tls",
            Self::Protocol => "protocol",
            Self::HttpStatus => "http_status",
            Self::Assertion => "assertion",
        }
    }
}

impl From<ErrorKind> for ErrorCategory {
    fn from(kind: ErrorKind) -> Self {
        match kind {
            ErrorKind::Timeout => Self::Timeout,
            ErrorKind::Connect => Self::Connect,
            ErrorKind::Tls => Self::Tls,
            ErrorKind::Protocol => Self::Protocol,
            ErrorKind::HttpStatus => Self::HttpStatus,
            ErrorKind::Assertion => Self::Assertion,
        }
    }
}

impl fmt::Display for ErrorCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Aggregate request outcome counts and derived error percentage.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RequestCountsReport {
    pub total: u64,
    pub ok: u64,
    pub failed: u64,
    pub error_rate_pct: f64,
}

/// Latency distribution summary in milliseconds (successful requests only).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LatencyReport {
    pub min: f64,
    pub mean: f64,
    pub p50: f64,
    pub p90: f64,
    pub p95: f64,
    pub p99: f64,
    pub p99_9: f64,
    pub max: f64,
}

impl LatencyReport {
    /// Extracts summary percentiles from a [`Stats`] histogram.
    ///
    /// Returns `None` when no requests succeeded so failure-only runs never
    /// fabricate zero-millisecond latency numbers.
    pub fn from_stats(stats: &Stats) -> Option<Self> {
        Some(Self {
            min: duration_to_ms(stats.min()?),
            mean: duration_to_ms(stats.mean()?),
            p50: duration_to_ms(stats.percentile(50.0)?),
            p90: duration_to_ms(stats.percentile(90.0)?),
            p95: duration_to_ms(stats.percentile(95.0)?),
            p99: duration_to_ms(stats.percentile(99.0)?),
            p99_9: duration_to_ms(stats.percentile(99.9)?),
            max: duration_to_ms(stats.max()?),
        })
    }
}

/// Metrics captured either for the whole run or for a single scenario step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricsReport {
    pub requests: RequestCountsReport,
    pub rps: f64,
    pub ok_rps: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<LatencyReport>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub errors: BTreeMap<ErrorCategory, u64>,
}

impl MetricsReport {
    /// Converts accumulated [`Stats`] and measured elapsed time into a serializable report.
    pub fn from_stats(stats: &Stats, elapsed: Duration) -> Self {
        let counts = stats.counts();
        let total = counts.ok.saturating_add(counts.failed);
        let error_rate_pct = if total == 0 {
            0.0
        } else {
            (counts.failed as f64 / total as f64) * 100.0
        };
        let secs = elapsed.as_secs_f64();
        let (rps, ok_rps) = if secs > 0.0 {
            (total as f64 / secs, counts.ok as f64 / secs)
        } else {
            (0.0, 0.0)
        };
        let errors = stats
            .errors()
            .filter(|(_, count)| *count > 0)
            .map(|(kind, count)| (ErrorCategory::from(kind), count))
            .collect();

        Self {
            requests: RequestCountsReport {
                total,
                ok: counts.ok,
                failed: counts.failed,
                error_rate_pct,
            },
            rps,
            ok_rps,
            latency_ms: LatencyReport::from_stats(stats),
            errors,
        }
    }
}

/// Per-step metrics within a multi-step scenario or directory run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepReport {
    pub name: String,
    pub metrics: MetricsReport,
}

impl StepReport {
    pub fn from_stats(name: impl Into<String>, stats: &Stats, elapsed: Duration) -> Self {
        Self {
            name: name.into(),
            metrics: MetricsReport::from_stats(stats, elapsed),
        }
    }
}

/// Serializable representation of a truncated body sample.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BodySampleReport {
    pub text: String,
    pub full_len: usize,
    pub truncated: bool,
}

impl From<&BodySample> for BodySampleReport {
    fn from(sample: &BodySample) -> Self {
        Self {
            text: sample.as_str().to_owned(),
            full_len: sample.full_len(),
            truncated: sample.is_truncated(),
        }
    }
}

/// Serializable representation of a sampled failing request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestSampleReport {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: BodySampleReport,
}

impl From<&RequestSample> for RequestSampleReport {
    fn from(sample: &RequestSample) -> Self {
        Self {
            method: sample.method.clone(),
            url: sample.url.clone(),
            headers: sample.headers.clone(),
            body: BodySampleReport::from(&sample.body),
        }
    }
}

/// Serializable representation of a sampled failing response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponseSampleReport {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: BodySampleReport,
}

impl From<&ResponseSample> for ResponseSampleReport {
    fn from(sample: &ResponseSample) -> Self {
        Self {
            status: sample.status,
            headers: sample.headers.clone(),
            body: BodySampleReport::from(&sample.body),
        }
    }
}

/// Serializable failure sample retained from a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureSampleReport {
    pub at_ms: u64,
    pub kind: ErrorCategory,
    pub message: String,
    pub request: RequestSampleReport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<ResponseSampleReport>,
}

impl From<&FailureSample> for FailureSampleReport {
    fn from(sample: &FailureSample) -> Self {
        Self {
            at_ms: u64::try_from(sample.at.as_millis()).unwrap_or(u64::MAX),
            kind: ErrorCategory::from(sample.kind),
            message: sample.message.clone(),
            request: RequestSampleReport::from(&sample.request),
            response: sample.response.as_ref().map(ResponseSampleReport::from),
        }
    }
}

/// Complete structured report of a load test execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoadReport {
    pub schema_version: u32,
    pub tool_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    pub config: RunConfigReport,
    #[serde(default)]
    pub client_bottleneck: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub summary: MetricsReport,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<StepReport>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failure_samples: Vec<FailureSampleReport>,
}

impl LoadReport {
    /// Builds a structured report from aggregated [`Stats`] and optional per-step [`Stats`].
    pub fn from_stats(config: RunConfigReport, summary: &Stats, steps: &[(&str, &Stats)]) -> Self {
        let elapsed = config.elapsed();
        let summary_metrics = MetricsReport::from_stats(summary, elapsed);
        let step_reports = steps
            .iter()
            .map(|(name, stats)| StepReport::from_stats(*name, stats, elapsed))
            .collect();

        Self {
            schema_version: REPORT_SCHEMA_VERSION,
            tool_version: env!("CARGO_PKG_VERSION").to_owned(),
            timestamp: None,
            config,
            client_bottleneck: false,
            warnings: Vec::new(),
            summary: summary_metrics,
            steps: step_reports,
            failure_samples: Vec::new(),
        }
    }

    /// Sets an explicit RFC 3339 UTC timestamp on the report.
    pub fn with_timestamp(mut self, timestamp: Option<String>) -> Self {
        self.timestamp = timestamp;
        self
    }

    /// Populates `timestamp` with the current UTC wall-clock time.
    pub fn with_now_timestamp(mut self) -> Self {
        self.timestamp = format_utc_timestamp(SystemTime::now());
        self
    }

    /// Flags the report as client-bottlenecked and records the explanation.
    pub fn with_client_bottleneck(mut self, warning: impl Into<String>) -> Self {
        self.client_bottleneck = true;
        self.warnings.push(warning.into());
        self
    }

    /// Attaches a non-fatal warning message to the report.
    pub fn with_warning(mut self, warning: impl Into<String>) -> Self {
        self.warnings.push(warning.into());
        self
    }

    /// Attaches retained failure samples (should be redacted, which [`FailureSamples::new`] does by default).
    pub fn with_failure_samples(mut self, samples: &FailureSamples) -> Self {
        self.failure_samples = samples.iter().map(FailureSampleReport::from).collect();
        self
    }

    /// Serializes this report as pretty-printed JSON.
    pub fn to_json_pretty(&self) -> Result<String, ReportError> {
        serde_json::to_string_pretty(self).map_err(|source| ReportError::Json {
            context: "serializing load report".to_owned(),
            source,
        })
    }

    /// Serializes this report as compact single-line JSON.
    pub fn to_json_compact(&self) -> Result<String, ReportError> {
        serde_json::to_string(self).map_err(|source| ReportError::Json {
            context: "serializing load report".to_owned(),
            source,
        })
    }

    /// Parses a [`LoadReport`] from JSON and validates its schema version.
    pub fn from_json_str(json: &str) -> Result<Self, ReportError> {
        let report: Self = serde_json::from_str(json).map_err(|source| ReportError::Json {
            context: "parsing load report".to_owned(),
            source,
        })?;
        if report.schema_version != REPORT_SCHEMA_VERSION {
            return Err(ReportError::UnsupportedSchemaVersion {
                found: report.schema_version,
                supported: REPORT_SCHEMA_VERSION,
            });
        }
        Ok(report)
    }

    /// Writes this report as pretty-printed JSON to `path`.
    pub fn write_json_file(&self, path: impl AsRef<Path>) -> Result<(), ReportError> {
        let path = path.as_ref();
        let mut json = self.to_json_pretty()?;
        json.push('\n');
        fs::write(path, json).map_err(|source| ReportError::Io {
            path: path.to_path_buf(),
            source,
        })
    }

    /// Reads and validates a [`LoadReport`] from a JSON file on disk.
    pub fn read_json_file(path: impl AsRef<Path>) -> Result<Self, ReportError> {
        let path = path.as_ref();
        let content = fs::read_to_string(path).map_err(|source| ReportError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_json_str(&content).map_err(|err| match err {
            ReportError::Json { source, .. } => ReportError::Json {
                context: format!("parsing `{}`", path.display()),
                source,
            },
            other => other,
        })
    }

    /// Finds a per-step report by exact step name.
    pub fn step(&self, name: &str) -> Option<&StepReport> {
        self.steps.iter().find(|step| step.name == name)
    }
}

/// Renders a human-readable plain-text summary suitable for non-TTY and CI output.
pub fn format_text_report(report: &LoadReport) -> String {
    let mut out = String::new();

    let label = report
        .config
        .scenario
        .as_deref()
        .unwrap_or(&report.config.target);
    let _ = write!(out, "Target: {label}");
    if let Some(env) = &report.config.environment {
        let _ = write!(out, " (env: {env})");
    }
    out.push('\n');

    let _ = writeln!(
        out,
        "Load:   {} | elapsed {} (warmup {})",
        report.config.load_model,
        format_duration_ms(report.config.elapsed_ms as f64),
        format_duration_ms(report.config.warmup_ms as f64),
    );

    if report.client_bottleneck || !report.warnings.is_empty() {
        out.push('\n');
        if report.client_bottleneck && report.warnings.is_empty() {
            let _ = writeln!(
                out,
                "WARNING: client bottleneck detected; latency and throughput numbers may be unreliable"
            );
        }
        for warning in &report.warnings {
            let _ = writeln!(out, "WARNING: {warning}");
        }
    }

    out.push('\n');
    let req = &report.summary.requests;
    let _ = writeln!(
        out,
        "Requests: {} total | {} ok | {} failed ({:.2}%)",
        req.total, req.ok, req.failed, req.error_rate_pct
    );
    let _ = writeln!(
        out,
        "Throughput: {:.1} req/s ({:.1} ok/s)",
        report.summary.rps, report.summary.ok_rps
    );

    match &report.summary.latency_ms {
        Some(lat) => {
            let _ = writeln!(
                out,
                "Latency:  min={}  p50={}  p90={}  p95={}  p99={}  p99.9={}  max={}  mean={}",
                format_duration_ms(lat.min),
                format_duration_ms(lat.p50),
                format_duration_ms(lat.p90),
                format_duration_ms(lat.p95),
                format_duration_ms(lat.p99),
                format_duration_ms(lat.p99_9),
                format_duration_ms(lat.max),
                format_duration_ms(lat.mean),
            );
        }
        None => {
            let _ = writeln!(out, "Latency:  n/a (no successful requests)");
        }
    }

    if !report.summary.errors.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "Errors:");
        for (category, count) in &report.summary.errors {
            let _ = writeln!(out, "  {category:<12} {count}");
        }
    }

    if !report.steps.is_empty() {
        out.push('\n');
        let name_width = report
            .steps
            .iter()
            .map(|s| s.name.len())
            .max()
            .unwrap_or(4)
            .max(4);
        let _ = writeln!(
            out,
            "{:<width$}  {:>9}  {:>9}  {:>9}  {:>9}  {:>8}",
            "Step",
            "RPS",
            "p50",
            "p95",
            "p99",
            "Failed",
            width = name_width
        );
        for step in &report.steps {
            let (p50, p95, p99) = match &step.metrics.latency_ms {
                Some(lat) => (
                    format_duration_ms(lat.p50),
                    format_duration_ms(lat.p95),
                    format_duration_ms(lat.p99),
                ),
                None => ("n/a".to_owned(), "n/a".to_owned(), "n/a".to_owned()),
            };
            let _ = writeln!(
                out,
                "{:<width$}  {:>9.1}  {:>9}  {:>9}  {:>9}  {:>8}",
                step.name,
                step.metrics.rps,
                p50,
                p95,
                p99,
                step.metrics.requests.failed,
                width = name_width
            );
        }
    }

    out
}

/// Formats a millisecond value into a compact human-readable duration string.
pub fn format_duration_ms(ms: f64) -> String {
    if !ms.is_finite() {
        return "n/a".to_owned();
    }
    let sign = if ms < 0.0 { "-" } else { "" };
    let abs = ms.abs();
    if abs == 0.0 {
        return "0ms".to_owned();
    }
    if abs < 1.0 {
        let us = (abs * 1000.0).round() as u64;
        format!("{sign}{us}us")
    } else if abs < 1000.0 {
        format!("{sign}{}", format_trimmed_1dp(abs, "ms"))
    } else {
        format!("{sign}{}", format_trimmed_2dp(abs / 1000.0, "s"))
    }
}

fn format_trimmed_1dp(val: f64, suffix: &str) -> String {
    let s = format!("{val:.1}");
    let trimmed = s.strip_suffix(".0").unwrap_or(&s);
    format!("{trimmed}{suffix}")
}

fn format_trimmed_2dp(val: f64, suffix: &str) -> String {
    let s = format!("{val:.2}");
    let trimmed = s
        .strip_suffix(".00")
        .or_else(|| s.strip_suffix('0'))
        .unwrap_or(&s);
    format!("{trimmed}{suffix}")
}

pub(crate) fn duration_to_ms(duration: Duration) -> f64 {
    duration.as_micros() as f64 / 1000.0
}

/// Formats a [`SystemTime`] as an RFC 3339 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
pub(crate) fn format_utc_timestamp(time: SystemTime) -> Option<String> {
    let secs = time.duration_since(UNIX_EPOCH).ok()?.as_secs();
    let days = (secs / 86_400) as i64;
    let secs_of_day = secs % 86_400;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant's civil-from-days algorithm (UTC proleptic Gregorian calendar).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    Some(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use brunt_stats::FailureSamples;

    fn sample_config() -> RunConfigReport {
        RunConfigReport {
            target: "checkout".to_owned(),
            scenario: Some("checkout".to_owned()),
            environment: Some("staging".to_owned()),
            load_model: LoadModelReport::FixedRate {
                rps: 500,
                max_vus: 50,
                coordinated_omission_corrected: true,
            },
            configured_duration_ms: 60_000,
            warmup_ms: 5_000,
            elapsed_ms: 10_000,
        }
    }

    #[test]
    fn builds_and_roundtrips_json_report() {
        let mut cart = Stats::default();
        let mut order = Stats::default();
        for ms in 1..=100 {
            cart.record_success(Duration::from_millis(ms));
            order.record_success(Duration::from_millis(ms * 2));
        }
        order.record_failure(ErrorKind::Timeout);
        order.record_failure(ErrorKind::HttpStatus);
        order.record_failure(ErrorKind::Timeout);

        let mut summary = Stats::default();
        summary.merge(&cart);
        summary.merge(&order);

        let mut failures = FailureSamples::new(4);
        failures.push(FailureSample {
            at: Duration::from_millis(1_250),
            step: 0,
            kind: ErrorKind::HttpStatus,
            message: "HTTP 500".to_owned(),
            request: RequestSample {
                method: "POST".to_owned(),
                url: "https://api.example.com/orders?token=secret123".to_owned(),
                headers: vec![("Authorization".to_owned(), "Bearer secret123".to_owned())],
                body: BodySample::new(br#"{"password":"secret123"}"#),
            },
            response: Some(ResponseSample {
                status: 500,
                headers: vec![("content-type".to_owned(), "application/json".to_owned())],
                body: BodySample::new(br#"{"error":"boom"}"#),
            }),
        });

        let report = LoadReport::from_stats(
            sample_config(),
            &summary,
            &[("checkout/cart.yml", &cart), ("checkout/order.yml", &order)],
        )
        .with_timestamp(Some("2026-12-26T13:30:00Z".to_owned()))
        .with_failure_samples(&failures);

        assert_eq!(report.schema_version, REPORT_SCHEMA_VERSION);
        assert_eq!(report.summary.requests.total, 203);
        assert_eq!(report.summary.requests.ok, 200);
        assert_eq!(report.summary.requests.failed, 3);
        assert_eq!(report.summary.errors[&ErrorCategory::Timeout], 2);
        assert_eq!(report.summary.errors[&ErrorCategory::HttpStatus], 1);
        assert_eq!(report.steps.len(), 2);

        let json = report.to_json_pretty().unwrap();
        assert!(
            !json.contains("secret123"),
            "secrets leaked into JSON: {json}"
        );
        let parsed = LoadReport::from_json_str(&json).unwrap();
        assert_eq!(parsed, report);
    }

    #[test]
    fn rejects_unsupported_schema_version() {
        let mut report = LoadReport::from_stats(sample_config(), &Stats::default(), &[]);
        report.schema_version = 99;
        let json = report.to_json_compact().unwrap();
        let err = LoadReport::from_json_str(&json).unwrap_err();
        assert!(matches!(
            err,
            ReportError::UnsupportedSchemaVersion {
                found: 99,
                supported: 1
            }
        ));
    }

    #[test]
    fn failure_only_run_has_no_latency_and_renders_cleanly() {
        let mut stats = Stats::default();
        stats.record_failure(ErrorKind::Connect);
        stats.record_failure(ErrorKind::Connect);

        let report = LoadReport::from_stats(sample_config(), &stats, &[])
            .with_client_bottleneck("target 500 RPS not achieved (actual 120 RPS)");

        assert!(report.summary.latency_ms.is_none());
        assert!((report.summary.requests.error_rate_pct - 100.0).abs() < 1e-9);

        let text = format_text_report(&report);
        assert!(text.contains("WARNING: target 500 RPS not achieved"));
        assert!(text.contains("Latency:  n/a (no successful requests)"));
        assert!(text.contains("connect"));
    }

    #[test]
    fn formats_utc_timestamps_accurately() {
        assert_eq!(
            format_utc_timestamp(UNIX_EPOCH).as_deref(),
            Some("1970-01-01T00:00:00Z")
        );
        // 2024-02-29T23:59:59Z (leap day)
        let leap = UNIX_EPOCH + Duration::from_secs(1_709_251_199);
        assert_eq!(
            format_utc_timestamp(leap).as_deref(),
            Some("2024-02-29T23:59:59Z")
        );
    }

    #[test]
    fn formats_human_durations() {
        assert_eq!(format_duration_ms(0.0), "0ms");
        assert_eq!(format_duration_ms(0.45), "450us");
        assert_eq!(format_duration_ms(12.0), "12ms");
        assert_eq!(format_duration_ms(12.34), "12.3ms");
        assert_eq!(format_duration_ms(1250.0), "1.25s");
        assert_eq!(format_duration_ms(2000.0), "2s");
    }
}
