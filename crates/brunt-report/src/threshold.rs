use std::fmt::{self, Write as _};

use serde::{Deserialize, Serialize};

use crate::{
    EXIT_OK, EXIT_THRESHOLD_FAILED, LoadReport, MetricsReport, ReportError, format_duration_ms,
};

const COMPARE_EPS: f64 = 1e-9;

/// Metric referenced by a `--fail-if` threshold expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricKind {
    Min,
    Mean,
    P50,
    P90,
    P95,
    P99,
    P99_9,
    Max,
    ErrorRate,
    Rps,
    OkRps,
    Failed,
    Ok,
    Total,
}

impl MetricKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Min => "min",
            Self::Mean => "mean",
            Self::P50 => "p50",
            Self::P90 => "p90",
            Self::P95 => "p95",
            Self::P99 => "p99",
            Self::P99_9 => "p99.9",
            Self::Max => "max",
            Self::ErrorRate => "error_rate",
            Self::Rps => "rps",
            Self::OkRps => "ok_rps",
            Self::Failed => "failed",
            Self::Ok => "ok",
            Self::Total => "total",
        }
    }

    pub const fn is_latency(self) -> bool {
        matches!(
            self,
            Self::Min
                | Self::Mean
                | Self::P50
                | Self::P90
                | Self::P95
                | Self::P99
                | Self::P99_9
                | Self::Max
        )
    }

    pub const fn is_rate(self) -> bool {
        matches!(self, Self::Rps | Self::OkRps)
    }

    fn parse(raw: &str) -> Option<Self> {
        let normalized = raw.trim().to_ascii_lowercase();
        let stripped = normalized.strip_prefix("latency.").unwrap_or(&normalized);
        match stripped {
            "min" => Some(Self::Min),
            "mean" | "avg" => Some(Self::Mean),
            "p50" => Some(Self::P50),
            "p90" => Some(Self::P90),
            "p95" => Some(Self::P95),
            "p99" => Some(Self::P99),
            "p99.9" | "p99_9" | "p999" => Some(Self::P99_9),
            "max" => Some(Self::Max),
            "error_rate" | "error-rate" if !normalized.starts_with("latency.") => {
                Some(Self::ErrorRate)
            }
            "rps" if !normalized.starts_with("latency.") => Some(Self::Rps),
            "ok_rps" | "ok-rps" if !normalized.starts_with("latency.") => Some(Self::OkRps),
            "failed" | "errors" if !normalized.starts_with("latency.") => Some(Self::Failed),
            "ok" if !normalized.starts_with("latency.") => Some(Self::Ok),
            "total" | "requests" if !normalized.starts_with("latency.") => Some(Self::Total),
            _ => None,
        }
    }

    fn extract(self, metrics: &MetricsReport) -> Option<f64> {
        match self {
            Self::Min => metrics.latency_ms.as_ref().map(|l| l.min),
            Self::Mean => metrics.latency_ms.as_ref().map(|l| l.mean),
            Self::P50 => metrics.latency_ms.as_ref().map(|l| l.p50),
            Self::P90 => metrics.latency_ms.as_ref().map(|l| l.p90),
            Self::P95 => metrics.latency_ms.as_ref().map(|l| l.p95),
            Self::P99 => metrics.latency_ms.as_ref().map(|l| l.p99),
            Self::P99_9 => metrics.latency_ms.as_ref().map(|l| l.p99_9),
            Self::Max => metrics.latency_ms.as_ref().map(|l| l.max),
            Self::ErrorRate => Some(metrics.requests.error_rate_pct),
            Self::Rps => Some(metrics.rps),
            Self::OkRps => Some(metrics.ok_rps),
            Self::Failed => Some(metrics.requests.failed as f64),
            Self::Ok => Some(metrics.requests.ok as f64),
            Self::Total => Some(metrics.requests.total as f64),
        }
    }

    fn format_value(self, value: f64) -> String {
        if self.is_latency() {
            format_duration_ms(value)
        } else if matches!(self, Self::ErrorRate) {
            format!("{value:.2}%")
        } else if self.is_rate() {
            format!("{value:.1}/s")
        } else {
            format!("{}", value.round() as u64)
        }
    }
}

impl fmt::Display for MetricKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Identifies either an overall summary metric or a specific step's metric.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MetricSelector {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    pub metric: MetricKind,
}

impl fmt::Display for MetricSelector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.step {
            Some(step) => write!(f, "step({step:?}).{}", self.metric),
            None => write!(f, "{}", self.metric),
        }
    }
}

/// Comparison operator supported in `--fail-if` expressions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompareOp {
    Gt,
    Ge,
    Lt,
    Le,
    Eq,
    Ne,
}

impl CompareOp {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Eq => "==",
            Self::Ne => "!=",
        }
    }

    fn matches(self, lhs: f64, rhs: f64) -> bool {
        if lhs.is_nan() || rhs.is_nan() {
            return false;
        }
        match self {
            Self::Gt => lhs > rhs + COMPARE_EPS,
            Self::Ge => lhs >= rhs - COMPARE_EPS,
            Self::Lt => lhs < rhs - COMPARE_EPS,
            Self::Le => lhs <= rhs + COMPARE_EPS,
            Self::Eq => (lhs - rhs).abs() <= COMPARE_EPS,
            Self::Ne => (lhs - rhs).abs() > COMPARE_EPS,
        }
    }
}

impl fmt::Display for CompareOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Right-hand side of a `--fail-if` expression.
///
/// Any value with an explicit leading `+` or `-` sign is interpreted as a
/// baseline-relative delta (`+20%`, `+50ms`, `+1pp`, `-100/s`, `+5`); unsigned
/// values are absolute thresholds (`300ms`, `1%`, `500/s`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ThresholdTarget {
    /// Absolute duration threshold in milliseconds (for latency metrics).
    DurationMs(f64),
    /// Signed duration change against baseline in milliseconds (e.g. `+50ms`, `-10ms`).
    RelativeDurationMs(f64),
    /// Absolute percentage threshold (for `error_rate`, e.g. `1%`).
    AbsolutePercent(f64),
    /// Relative percentage change against baseline (e.g. `+20%`, `-10%`).
    RelativePercent(f64),
    /// Signed percentage-point change against baseline (for `error_rate`, e.g. `+1pp`).
    RelativePercentagePoints(f64),
    /// Plain numeric threshold (for `rps`, `ok_rps`, `failed`, `ok`, `total`).
    Number(f64),
    /// Signed numeric delta against baseline (e.g. `rps < -100/s`, `failed > +5`).
    RelativeNumber(f64),
}

impl ThresholdTarget {
    pub const fn requires_baseline(self) -> bool {
        matches!(
            self,
            Self::RelativeDurationMs(_)
                | Self::RelativePercent(_)
                | Self::RelativePercentagePoints(_)
                | Self::RelativeNumber(_)
        )
    }
}

/// Parsed and validated `--fail-if` rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThresholdExpr {
    pub raw: String,
    pub selector: MetricSelector,
    pub op: CompareOp,
    pub target: ThresholdTarget,
}

impl ThresholdExpr {
    /// Parses and validates a `--fail-if` expression such as:
    /// - `p99 > 300ms`
    /// - `p99 > +20%`
    /// - `error_rate > 1%`
    /// - `rps < -10%`
    /// - `step("checkout/order.yml").p99 > 500ms`
    pub fn parse(input: &str) -> Result<Self, ReportError> {
        let raw = input.trim();
        if raw.is_empty() {
            return Err(invalid(raw, "expression cannot be empty"));
        }

        let (lhs_raw, op, rhs_raw) = split_expression(raw)?;
        let selector = parse_selector(raw, lhs_raw)?;
        let target = parse_target(raw, selector.metric, rhs_raw)?;

        Ok(Self {
            raw: raw.to_owned(),
            selector,
            op,
            target,
        })
    }

    /// Returns `true` when this rule compares against a baseline report.
    pub const fn requires_baseline(&self) -> bool {
        self.target.requires_baseline()
    }
}

/// Evaluation state of a single threshold rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ThresholdStatus {
    /// Condition evaluated to `false` (threshold not breached).
    Passed,
    /// Condition evaluated to `true` (CI gate should fail).
    Triggered,
    /// Metric or step was unavailable, so the rule could not pass.
    Unavailable { reason: String },
}

/// Evaluation outcome for one `--fail-if` rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThresholdEvaluation {
    pub expression: String,
    pub status: ThresholdStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta_pct: Option<f64>,
    pub message: String,
}

impl ThresholdEvaluation {
    pub fn passed(&self) -> bool {
        matches!(self.status, ThresholdStatus::Passed)
    }
}

/// Aggregate result of evaluating all configured `--fail-if` expressions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThresholdReport {
    pub results: Vec<ThresholdEvaluation>,
}

impl ThresholdReport {
    /// Returns `true` iff every configured rule passed.
    pub fn passed(&self) -> bool {
        self.results.iter().all(ThresholdEvaluation::passed)
    }

    /// Maps evaluation status to the process exit code (`0` on pass, `1` on breach/unavailable).
    pub fn exit_code(&self) -> u8 {
        if self.passed() {
            EXIT_OK
        } else {
            EXIT_THRESHOLD_FAILED
        }
    }

    /// Returns the number of rules that did not pass.
    pub fn failed_count(&self) -> usize {
        self.results.iter().filter(|r| !r.passed()).count()
    }
}

/// Evaluates `exprs` against `current` and an optional `baseline` report.
///
/// Fails immediately with [`ReportError::BaselineRequired`] if any expression
/// references a baseline-relative threshold (`+20%`, `-10%`, `+1pp`) without a
/// baseline report.
pub fn evaluate_thresholds(
    exprs: &[ThresholdExpr],
    current: &LoadReport,
    baseline: Option<&LoadReport>,
) -> Result<ThresholdReport, ReportError> {
    if baseline.is_none() {
        for expr in exprs {
            if expr.requires_baseline() {
                return Err(ReportError::BaselineRequired {
                    expression: expr.raw.clone(),
                });
            }
        }
    }

    let mut results = Vec::with_capacity(exprs.len());
    for expr in exprs {
        results.push(evaluate_one(expr, current, baseline));
    }
    Ok(ThresholdReport { results })
}

/// Formats threshold evaluation results for plain-text CLI / CI output.
pub fn format_threshold_report(report: &ThresholdReport) -> String {
    let mut out = String::new();
    if report.results.is_empty() {
        return out;
    }

    let _ = writeln!(out, "Thresholds:");
    for result in &report.results {
        let tag = match result.status {
            ThresholdStatus::Passed => "PASS",
            ThresholdStatus::Triggered => "FAIL",
            ThresholdStatus::Unavailable { .. } => "FAIL",
        };
        let _ = writeln!(out, "  [{tag}] {}: {}", result.expression, result.message);
    }
    out
}

fn evaluate_one(
    expr: &ThresholdExpr,
    current: &LoadReport,
    baseline: Option<&LoadReport>,
) -> ThresholdEvaluation {
    let current_metrics = match &expr.selector.step {
        Some(step_name) => match current.step(step_name) {
            Some(step) => &step.metrics,
            None => {
                let reason = format!("step `{step_name}` not found in current report");
                return unavailable(expr, None, None, reason);
            }
        },
        None => &current.summary,
    };

    let Some(actual) = expr.selector.metric.extract(current_metrics) else {
        let reason = format!(
            "metric `{}` unavailable in current report (no successful requests)",
            expr.selector
        );
        return unavailable(expr, None, None, reason);
    };

    match expr.target {
        ThresholdTarget::DurationMs(limit_ms) => {
            let triggered = expr.op.matches(actual, limit_ms);
            let actual_fmt = format_duration_ms(actual);
            let limit_fmt = format_duration_ms(limit_ms);
            ThresholdEvaluation {
                expression: expr.raw.clone(),
                status: status_from_trigger(triggered),
                actual: Some(actual),
                baseline: None,
                delta_pct: None,
                message: format!(
                    "{} is {actual_fmt} (fail if {} {limit_fmt})",
                    expr.selector, expr.op
                ),
            }
        }
        ThresholdTarget::AbsolutePercent(limit_pct) => {
            let triggered = expr.op.matches(actual, limit_pct);
            ThresholdEvaluation {
                expression: expr.raw.clone(),
                status: status_from_trigger(triggered),
                actual: Some(actual),
                baseline: None,
                delta_pct: None,
                message: format!(
                    "{} is {actual:.2}% (fail if {} {limit_pct:.2}%)",
                    expr.selector, expr.op
                ),
            }
        }
        ThresholdTarget::Number(limit) => {
            let triggered = expr.op.matches(actual, limit);
            let actual_fmt = expr.selector.metric.format_value(actual);
            let limit_fmt = expr.selector.metric.format_value(limit);
            ThresholdEvaluation {
                expression: expr.raw.clone(),
                status: status_from_trigger(triggered),
                actual: Some(actual),
                baseline: None,
                delta_pct: None,
                message: format!(
                    "{} is {actual_fmt} (fail if {} {limit_fmt})",
                    expr.selector, expr.op
                ),
            }
        }
        ThresholdTarget::RelativeDurationMs(limit_delta_ms) => {
            let base_val = match extract_baseline_value(expr, baseline, actual) {
                Ok(val) => val,
                Err(eval) => return eval,
            };
            let delta_ms = actual - base_val;
            let triggered = expr.op.matches(delta_ms, limit_delta_ms);
            let base_fmt = format_duration_ms(base_val);
            let actual_fmt = format_duration_ms(actual);
            let delta_fmt = format_signed_duration_ms(delta_ms);
            let limit_fmt = format_signed_duration_ms(limit_delta_ms);
            ThresholdEvaluation {
                expression: expr.raw.clone(),
                status: status_from_trigger(triggered),
                actual: Some(actual),
                baseline: Some(base_val),
                delta_pct: percent_change(base_val, actual),
                message: format!(
                    "{} changed {base_fmt} -> {actual_fmt} ({delta_fmt}; fail if {} {limit_fmt})",
                    expr.selector, expr.op
                ),
            }
        }
        ThresholdTarget::RelativeNumber(limit_delta) => {
            let base_val = match extract_baseline_value(expr, baseline, actual) {
                Ok(val) => val,
                Err(eval) => return eval,
            };
            let delta = actual - base_val;
            let triggered = expr.op.matches(delta, limit_delta);
            let base_fmt = expr.selector.metric.format_value(base_val);
            let actual_fmt = expr.selector.metric.format_value(actual);
            let delta_fmt = format_signed_metric_delta(expr.selector.metric, delta);
            let limit_fmt = format_signed_metric_delta(expr.selector.metric, limit_delta);
            ThresholdEvaluation {
                expression: expr.raw.clone(),
                status: status_from_trigger(triggered),
                actual: Some(actual),
                baseline: Some(base_val),
                delta_pct: percent_change(base_val, actual),
                message: format!(
                    "{} changed {base_fmt} -> {actual_fmt} ({delta_fmt}; fail if {} {limit_fmt})",
                    expr.selector, expr.op
                ),
            }
        }
        ThresholdTarget::RelativePercent(limit_pct) => {
            let base_val = match extract_baseline_value(expr, baseline, actual) {
                Ok(val) => val,
                Err(eval) => return eval,
            };

            let raw_delta_pct = if base_val.abs() <= COMPARE_EPS {
                if actual.abs() <= COMPARE_EPS {
                    0.0
                } else if actual > 0.0 {
                    f64::INFINITY
                } else {
                    f64::NEG_INFINITY
                }
            } else {
                ((actual - base_val) / base_val) * 100.0
            };

            let triggered = expr.op.matches(raw_delta_pct, limit_pct);
            let delta_pct = raw_delta_pct.is_finite().then_some(raw_delta_pct);
            let base_fmt = expr.selector.metric.format_value(base_val);
            let actual_fmt = expr.selector.metric.format_value(actual);
            let delta_desc = match delta_pct {
                Some(pct) => format!("{pct:+.1}%"),
                None => "+inf% (baseline was 0)".to_owned(),
            };

            ThresholdEvaluation {
                expression: expr.raw.clone(),
                status: status_from_trigger(triggered),
                actual: Some(actual),
                baseline: Some(base_val),
                delta_pct,
                message: format!(
                    "{} changed {base_fmt} -> {actual_fmt} ({delta_desc}; fail if {} {limit_pct:+.1}%)",
                    expr.selector, expr.op
                ),
            }
        }
        ThresholdTarget::RelativePercentagePoints(limit_pp) => {
            let base_val = match extract_baseline_value(expr, baseline, actual) {
                Ok(val) => val,
                Err(eval) => return eval,
            };

            let delta_pp = actual - base_val;
            let triggered = expr.op.matches(delta_pp, limit_pp);
            ThresholdEvaluation {
                expression: expr.raw.clone(),
                status: status_from_trigger(triggered),
                actual: Some(actual),
                baseline: Some(base_val),
                delta_pct: percent_change(base_val, actual),
                message: format!(
                    "{} changed {base_val:.2}% -> {actual:.2}% ({delta_pp:+.2}pp; fail if {} {limit_pp:+.2}pp)",
                    expr.selector, expr.op
                ),
            }
        }
    }
}

fn extract_baseline_value(
    expr: &ThresholdExpr,
    baseline: Option<&LoadReport>,
    actual: f64,
) -> Result<f64, ThresholdEvaluation> {
    let baseline_report = baseline.expect("baseline presence validated upfront");
    let baseline_metrics = match &expr.selector.step {
        Some(step_name) => match baseline_report.step(step_name) {
            Some(step) => &step.metrics,
            None => {
                let reason = format!("step `{step_name}` not found in baseline report");
                return Err(unavailable(expr, Some(actual), None, reason));
            }
        },
        None => &baseline_report.summary,
    };
    match expr.selector.metric.extract(baseline_metrics) {
        Some(val) => Ok(val),
        None => {
            let reason = format!("metric `{}` unavailable in baseline report", expr.selector);
            Err(unavailable(expr, Some(actual), None, reason))
        }
    }
}

fn percent_change(baseline: f64, current: f64) -> Option<f64> {
    if baseline.abs() <= COMPARE_EPS {
        if current.abs() <= COMPARE_EPS {
            Some(0.0)
        } else {
            None
        }
    } else {
        Some(((current - baseline) / baseline) * 100.0)
    }
}

fn format_signed_duration_ms(ms: f64) -> String {
    if ms > 0.0 {
        format!("+{}", format_duration_ms(ms))
    } else {
        format_duration_ms(ms)
    }
}

fn format_signed_metric_delta(metric: MetricKind, delta: f64) -> String {
    if metric.is_rate() {
        format!("{delta:+.1}/s")
    } else {
        format!("{:+}", delta.round() as i64)
    }
}

fn status_from_trigger(triggered: bool) -> ThresholdStatus {
    if triggered {
        ThresholdStatus::Triggered
    } else {
        ThresholdStatus::Passed
    }
}

fn unavailable(
    expr: &ThresholdExpr,
    actual: Option<f64>,
    baseline: Option<f64>,
    reason: String,
) -> ThresholdEvaluation {
    ThresholdEvaluation {
        expression: expr.raw.clone(),
        status: ThresholdStatus::Unavailable {
            reason: reason.clone(),
        },
        actual,
        baseline,
        delta_pct: None,
        message: reason,
    }
}

fn invalid(expression: &str, message: impl Into<String>) -> ReportError {
    ReportError::InvalidThreshold {
        expression: expression.to_owned(),
        message: message.into(),
    }
}

fn split_expression(raw: &str) -> Result<(&str, CompareOp, &str), ReportError> {
    let bytes = raw.as_bytes();
    let mut in_quote: Option<u8> = None;
    let mut paren_depth: usize = 0;
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && i + 1 < bytes.len() {
                let escaped = raw[i + 1..].chars().next().unwrap();
                i += 1 + escaped.len_utf8();
                continue;
            }
            if b == q {
                in_quote = None;
                i += 1;
                continue;
            }
            let ch = raw[i..].chars().next().unwrap();
            i += ch.len_utf8();
            continue;
        }

        match b {
            b'"' | b'\'' => {
                in_quote = Some(b);
                i += 1;
            }
            b'(' => {
                paren_depth += 1;
                i += 1;
            }
            b')' => {
                paren_depth = paren_depth.saturating_sub(1);
                i += 1;
            }
            b'>' | b'<' | b'=' | b'!' if paren_depth == 0 => {
                let (op, len) = if raw[i..].starts_with(">=") {
                    (CompareOp::Ge, 2)
                } else if raw[i..].starts_with("<=") {
                    (CompareOp::Le, 2)
                } else if raw[i..].starts_with("==") {
                    (CompareOp::Eq, 2)
                } else if raw[i..].starts_with("!=") {
                    (CompareOp::Ne, 2)
                } else if b == b'>' {
                    (CompareOp::Gt, 1)
                } else if b == b'<' {
                    (CompareOp::Lt, 1)
                } else if b == b'=' {
                    return Err(invalid(
                        raw,
                        "unexpected `=`; use `==` for equality comparisons",
                    ));
                } else {
                    return Err(invalid(raw, "unexpected `!`; did you mean `!=`?"));
                };

                let lhs = raw[..i].trim();
                let rhs = raw[i + len..].trim();
                if lhs.is_empty() {
                    return Err(invalid(raw, "missing metric name before operator"));
                }
                if rhs.is_empty() {
                    return Err(invalid(raw, "missing threshold value after operator"));
                }
                return Ok((lhs, op, rhs));
            }
            _ => i += 1,
        }
    }

    if in_quote.is_some() {
        return Err(invalid(raw, "unterminated quote in step selector"));
    }

    Err(invalid(
        raw,
        "missing comparison operator (expected one of `>`, `>=`, `<`, `<=`, `==`, `!=`)",
    ))
}

fn parse_selector(raw: &str, lhs: &str) -> Result<MetricSelector, ReportError> {
    if let Some(rest) = lhs.strip_prefix("step(") {
        let (step_name, after_paren) = parse_step_arg(raw, rest)?;
        let metric_part = after_paren
            .strip_prefix('.')
            .ok_or_else(|| invalid(raw, "expected `.metric` after `step(...)`"))?;
        let metric = MetricKind::parse(metric_part).ok_or_else(|| {
            invalid(
                raw,
                format!(
                    "unknown metric `{metric_part}` (expected one of min, mean, p50, p90, p95, p99, p99.9, max, error_rate, rps, ok_rps, failed, ok, total)"
                ),
            )
        })?;
        return Ok(MetricSelector {
            step: Some(step_name),
            metric,
        });
    }

    let metric = MetricKind::parse(lhs).ok_or_else(|| {
        invalid(
            raw,
            format!(
                "unknown metric `{lhs}` (expected one of min, mean, p50, p90, p95, p99, p99.9, max, error_rate, rps, ok_rps, failed, ok, total)"
            ),
        )
    })?;
    Ok(MetricSelector { step: None, metric })
}

fn parse_step_arg<'a>(raw: &str, rest: &'a str) -> Result<(String, &'a str), ReportError> {
    let trimmed = rest.trim_start();
    if trimmed.starts_with('"') || trimmed.starts_with('\'') {
        let quote = trimmed.as_bytes()[0];
        let mut name = String::new();
        let bytes = trimmed.as_bytes();
        let mut i = 1;
        let mut closed = false;
        while i < bytes.len() {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                let escaped = trimmed[i + 1..].chars().next().unwrap();
                name.push(escaped);
                i += 1 + escaped.len_utf8();
                continue;
            }
            if bytes[i] == quote {
                i += 1;
                closed = true;
                break;
            }
            let ch = trimmed[i..].chars().next().unwrap();
            name.push(ch);
            i += ch.len_utf8();
        }
        if !closed {
            return Err(invalid(raw, "unterminated quote inside `step(...)`"));
        }
        let after_quote = trimmed[i..].trim_start();
        let after_paren = after_quote
            .strip_prefix(')')
            .ok_or_else(|| invalid(raw, "expected `)` after step name"))?;
        if name.is_empty() {
            return Err(invalid(raw, "step name inside `step(...)` cannot be empty"));
        }
        return Ok((name, after_paren.trim_start()));
    }

    let close = trimmed
        .find(')')
        .ok_or_else(|| invalid(raw, "missing closing `)` in `step(...)`"))?;
    let name = trimmed[..close].trim();
    if name.is_empty() {
        return Err(invalid(raw, "step name inside `step(...)` cannot be empty"));
    }
    Ok((name.to_owned(), trimmed[close + 1..].trim_start()))
}

fn parse_target(raw: &str, metric: MetricKind, rhs: &str) -> Result<ThresholdTarget, ReportError> {
    let rhs = rhs.trim();
    let has_explicit_sign = rhs.starts_with('+') || rhs.starts_with('-');

    if let Some(num_str) = rhs.strip_suffix("pp") {
        if !matches!(metric, MetricKind::ErrorRate) {
            return Err(invalid(
                raw,
                format!(
                    "percentage-point unit `pp` is only valid for `error_rate`, not `{metric}`"
                ),
            ));
        }
        if !has_explicit_sign {
            return Err(invalid(
                raw,
                "percentage-point delta requires a leading `+` or `-` (e.g. `error_rate > +1pp`)",
            ));
        }
        let val = parse_finite_f64(raw, num_str)?;
        return Ok(ThresholdTarget::RelativePercentagePoints(val));
    }

    if let Some(num_str) = rhs.strip_suffix('%') {
        let val = parse_finite_f64(raw, num_str)?;
        if has_explicit_sign {
            return Ok(ThresholdTarget::RelativePercent(val));
        }
        if matches!(metric, MetricKind::ErrorRate) {
            if val < 0.0 {
                return Err(invalid(raw, "error_rate threshold cannot be negative"));
            }
            return Ok(ThresholdTarget::AbsolutePercent(val));
        }
        return Err(invalid(
            raw,
            format!(
                "percentage threshold for `{metric}` requires a leading `+` or `-` for baseline comparison (e.g. `{metric} > +20%`)"
            ),
        ));
    }

    if let Some(num_str) = rhs.strip_suffix("/s") {
        if !metric.is_rate() {
            return Err(invalid(
                raw,
                format!(
                    "`/s` unit is only valid for rate metrics (`rps`, `ok_rps`), not `{metric}`"
                ),
            ));
        }
        if has_explicit_sign {
            let val = parse_finite_f64(raw, num_str)?;
            return Ok(ThresholdTarget::RelativeNumber(val));
        }
        let val = parse_non_negative_f64(raw, num_str)?;
        return Ok(ThresholdTarget::Number(val));
    }

    if ends_with_duration_unit(rhs) {
        if !metric.is_latency() {
            return Err(invalid(
                raw,
                format!("duration threshold is only valid for latency metrics, not `{metric}`"),
            ));
        }
        if let Some(rest) = rhs.strip_prefix('+') {
            let ms = parse_duration_ms(raw, rest)?;
            return Ok(ThresholdTarget::RelativeDurationMs(ms));
        }
        if let Some(rest) = rhs.strip_prefix('-') {
            let ms = parse_duration_ms(raw, rest)?;
            return Ok(ThresholdTarget::RelativeDurationMs(-ms));
        }
        let ms = parse_duration_ms(raw, rhs)?;
        return Ok(ThresholdTarget::DurationMs(ms));
    }

    if metric.is_latency() {
        return Err(invalid(
            raw,
            format!(
                "latency metric `{metric}` requires a duration unit (`us`, `ms`, `s`, `m`, `h`) or signed baseline percentage (e.g. `{metric} > 300ms`, `{metric} > +20%`, `{metric} > +50ms`)"
            ),
        ));
    }
    if matches!(metric, MetricKind::ErrorRate) {
        return Err(invalid(
            raw,
            "metric `error_rate` requires `%` or signed `pp` (e.g. `error_rate > 1%`, `error_rate > +50%`)",
        ));
    }

    if has_explicit_sign {
        let val = parse_finite_f64(raw, rhs)?;
        return Ok(ThresholdTarget::RelativeNumber(val));
    }
    let val = parse_non_negative_f64(raw, rhs)?;
    Ok(ThresholdTarget::Number(val))
}

fn parse_finite_f64(raw: &str, s: &str) -> Result<f64, ReportError> {
    let val: f64 = s
        .trim()
        .parse()
        .map_err(|_| invalid(raw, format!("invalid number `{}`", s.trim())))?;
    if !val.is_finite() {
        return Err(invalid(raw, format!("non-finite number `{}`", s.trim())));
    }
    Ok(val)
}

fn parse_non_negative_f64(raw: &str, s: &str) -> Result<f64, ReportError> {
    let val = parse_finite_f64(raw, s)?;
    if val < 0.0 {
        return Err(invalid(raw, "threshold value cannot be negative"));
    }
    Ok(val)
}

fn ends_with_duration_unit(s: &str) -> bool {
    s.ends_with("ms")
        || s.ends_with("us")
        || s.ends_with("µs")
        || s.ends_with('s')
        || s.ends_with('m')
        || s.ends_with('h')
}

fn parse_duration_ms(raw: &str, input: &str) -> Result<f64, ReportError> {
    let s = input.trim();
    if s.is_empty() {
        return Err(invalid(raw, "duration cannot be empty"));
    }
    if s.starts_with('+') || s.starts_with('-') {
        return Err(invalid(
            raw,
            format!("unexpected sign in duration `{input}`"),
        ));
    }

    // Parse one or more `<number><unit>` parts (e.g. `300ms`, `1.5s`, `1m30s`).
    let mut rest = s;
    let mut total_ms = 0.0;
    let mut parts = 0usize;

    while !rest.is_empty() {
        let num_end = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        if num_end == 0 {
            return Err(invalid(
                raw,
                format!("expected a duration number at `{rest}`"),
            ));
        }
        let num_str = &rest[..num_end];
        let amount = parse_non_negative_f64(raw, num_str)?;
        rest = &rest[num_end..];

        let unit_end = rest
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .unwrap_or(rest.len());
        let unit = &rest[..unit_end];
        let factor_ms = match unit {
            "us" | "µs" => 0.001,
            "ms" => 1.0,
            "s" => 1_000.0,
            "m" => 60_000.0,
            "h" => 3_600_000.0,
            "" => {
                return Err(invalid(
                    raw,
                    "missing duration unit (expected `us`, `ms`, `s`, `m`, or `h`)",
                ));
            }
            other => {
                return Err(invalid(
                    raw,
                    format!(
                        "unsupported duration unit `{other}` (expected `us`, `ms`, `s`, `m`, or `h`)"
                    ),
                ));
            }
        };
        total_ms += amount * factor_ms;
        rest = &rest[unit_end..];
        parts += 1;
    }

    if parts == 0 || !total_ms.is_finite() {
        return Err(invalid(raw, format!("invalid duration `{input}`")));
    }
    Ok(total_ms)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use brunt_stats::{ErrorKind, Stats};

    use super::*;
    use crate::{LoadModelReport, RunConfigReport};

    fn make_report(
        latencies_ms: &[u64],
        failures: usize,
        step_ms: Option<(&str, u64)>,
    ) -> LoadReport {
        let mut summary = Stats::default();
        for &ms in latencies_ms {
            summary.record_success(Duration::from_millis(ms));
        }
        for _ in 0..failures {
            summary.record_failure(ErrorKind::Timeout);
        }
        let mut step_stats = Stats::default();
        let steps_vec;
        let step_refs: Vec<(&str, &Stats)> = if let Some((name, ms)) = step_ms {
            for _ in 0..10 {
                step_stats.record_success(Duration::from_millis(ms));
            }
            steps_vec = vec![(name, &step_stats)];
            steps_vec
        } else {
            Vec::new()
        };

        LoadReport::from_stats(
            RunConfigReport {
                target: "checkout".to_owned(),
                scenario: Some("checkout".to_owned()),
                environment: Some("staging".to_owned()),
                load_model: LoadModelReport::FixedConcurrency { vus: 10 },
                configured_duration_ms: 10_000,
                warmup_ms: 0,
                elapsed_ms: 10_000,
            },
            &summary,
            &step_refs,
        )
    }

    #[test]
    fn parses_common_fail_if_expressions() {
        let p99 = ThresholdExpr::parse("p99 > 300ms").unwrap();
        assert_eq!(p99.selector.metric, MetricKind::P99);
        assert_eq!(p99.op, CompareOp::Gt);
        assert_eq!(p99.target, ThresholdTarget::DurationMs(300.0));
        assert!(!p99.requires_baseline());

        let rel = ThresholdExpr::parse("p99 > +20%").unwrap();
        assert_eq!(rel.target, ThresholdTarget::RelativePercent(20.0));
        assert!(rel.requires_baseline());

        let err_rate = ThresholdExpr::parse("error_rate > 1%").unwrap();
        assert_eq!(err_rate.target, ThresholdTarget::AbsolutePercent(1.0));
        assert!(!err_rate.requires_baseline());

        let err_pp = ThresholdExpr::parse("error_rate > +0.5pp").unwrap();
        assert_eq!(
            err_pp.target,
            ThresholdTarget::RelativePercentagePoints(0.5)
        );
        assert!(err_pp.requires_baseline());

        let rps = ThresholdExpr::parse("rps < 500/s").unwrap();
        assert_eq!(rps.target, ThresholdTarget::Number(500.0));
        assert!(!rps.requires_baseline());

        let rel_dur = ThresholdExpr::parse("p99 > +50ms").unwrap();
        assert_eq!(rel_dur.target, ThresholdTarget::RelativeDurationMs(50.0));
        assert!(rel_dur.requires_baseline());

        let rel_rps = ThresholdExpr::parse("rps < -100/s").unwrap();
        assert_eq!(rel_rps.target, ThresholdTarget::RelativeNumber(-100.0));
        assert!(rel_rps.requires_baseline());

        let rel_failed = ThresholdExpr::parse("failed > +5").unwrap();
        assert_eq!(rel_failed.target, ThresholdTarget::RelativeNumber(5.0));
        assert!(rel_failed.requires_baseline());

        let step = ThresholdExpr::parse(r#"step("checkout/order.yml").p99.9 >= 1.5s"#).unwrap();
        assert_eq!(step.selector.step.as_deref(), Some("checkout/order.yml"));
        assert_eq!(step.selector.metric, MetricKind::P99_9);
        assert_eq!(step.op, CompareOp::Ge);
        assert_eq!(step.target, ThresholdTarget::DurationMs(1500.0));

        // Escaped non-ASCII UTF-8 characters inside quoted step names must not split codepoints.
        let utf8_step = ThresholdExpr::parse("step(\"caf\\é/order.yml\").p99 > 100ms").unwrap();
        assert_eq!(utf8_step.selector.step.as_deref(), Some("café/order.yml"));
        assert_eq!(utf8_step.selector.metric, MetricKind::P99);

        let compound = ThresholdExpr::parse("max > 1m30s").unwrap();
        assert_eq!(compound.target, ThresholdTarget::DurationMs(90_000.0));
    }

    #[test]
    fn rejects_invalid_or_ambiguous_thresholds() {
        for bad in [
            "",
            "p99 > 300",
            "p99 > 20%",
            "p99 = 300ms",
            "error_rate > 300ms",
            "error_rate > 1",
            "error_rate > 1pp",
            "rps < 100ms",
            "failed > 10/s",
            "unknown_metric > 10",
            "p99 > +-5ms",
            "p99 > 5d",
            "step().p99 > 10ms",
            r#"step("unterminated).p99 > 10ms"#,
        ] {
            assert!(
                ThresholdExpr::parse(bad).is_err(),
                "expected `{bad}` to be rejected"
            );
        }
    }

    #[test]
    fn evaluates_absolute_and_baseline_relative_thresholds() {
        let baseline = make_report(&[100; 100], 0, Some(("order.yml", 100)));
        let current = make_report(&[125; 98], 2, Some(("order.yml", 150)));

        let exprs = vec![
            ThresholdExpr::parse("p99 > 300ms").unwrap(), // 125ms -> PASS
            ThresholdExpr::parse("p99 > +20%").unwrap(),  // +25% -> FAIL
            ThresholdExpr::parse("error_rate > 1%").unwrap(), // 2% -> FAIL
            ThresholdExpr::parse("error_rate > +1pp").unwrap(), // +2pp -> FAIL
            ThresholdExpr::parse("step(order.yml).p99 > +40%").unwrap(), // +50% -> FAIL
            ThresholdExpr::parse("rps < -10%").unwrap(),  // 0% -> PASS
            ThresholdExpr::parse("p99 > +20ms").unwrap(), // +25ms -> FAIL
            ThresholdExpr::parse("failed > +1").unwrap(), // +2 -> FAIL
        ];

        let report = evaluate_thresholds(&exprs, &current, Some(&baseline)).unwrap();
        assert!(!report.passed());
        assert_eq!(report.exit_code(), EXIT_THRESHOLD_FAILED);
        assert_eq!(report.failed_count(), 6);
        assert!(report.results[0].passed());
        assert!(!report.results[1].passed());
        assert!(!report.results[2].passed());
        assert!(!report.results[3].passed());
        assert!(!report.results[4].passed());
        assert!(report.results[5].passed());
        assert!(!report.results[6].passed());
        assert!(!report.results[7].passed());

        let text = format_threshold_report(&report);
        assert!(text.contains("[PASS] p99 > 300ms"));
        assert!(text.contains("[FAIL] p99 > +20%"));
    }

    #[test]
    fn errors_when_relative_threshold_has_no_baseline() {
        let current = make_report(&[100; 10], 0, None);
        let exprs = vec![ThresholdExpr::parse("p99 > +20%").unwrap()];
        let err = evaluate_thresholds(&exprs, &current, None).unwrap_err();
        assert!(matches!(err, ReportError::BaselineRequired { .. }));
    }

    #[test]
    fn handles_zero_baseline_and_unavailable_metrics_safely() {
        let baseline = make_report(&[100; 100], 0, None);
        let current_with_errors = make_report(&[100; 99], 1, None);
        let exprs = vec![ThresholdExpr::parse("error_rate > +10%").unwrap()];
        let res = evaluate_thresholds(&exprs, &current_with_errors, Some(&baseline)).unwrap();
        assert!(!res.passed());
        assert_eq!(res.results[0].delta_pct, None); // avoids non-finite f64 in JSON

        // Failure-only run has no latency: `p99 > 300ms` must NOT silently pass.
        let all_failed = make_report(&[], 5, None);
        let lat_expr = vec![ThresholdExpr::parse("p99 > 300ms").unwrap()];
        let res = evaluate_thresholds(&lat_expr, &all_failed, None).unwrap();
        assert!(!res.passed());
        assert!(matches!(
            res.results[0].status,
            ThresholdStatus::Unavailable { .. }
        ));
    }

    #[test]
    fn handles_exact_boundary_without_float_noise() {
        // Use exact LatencyReport values to bypass HdrHistogram bucket quantization,
        // including 0.1 -> 0.12 where raw IEEE-754 yields 19.999999999999996%.
        let mut baseline = make_report(&[100; 10], 0, None);
        let mut current = make_report(&[120; 10], 0, None);
        baseline.summary.latency_ms.as_mut().unwrap().p99 = 0.1;
        current.summary.latency_ms.as_mut().unwrap().p99 = 0.12;

        let gt = vec![ThresholdExpr::parse("p99 > +20%").unwrap()];
        let ge = vec![ThresholdExpr::parse("p99 >= +20%").unwrap()];
        let eq = vec![ThresholdExpr::parse("p99 == +20%").unwrap()];
        assert!(
            evaluate_thresholds(&gt, &current, Some(&baseline))
                .unwrap()
                .passed()
        );
        assert!(
            !evaluate_thresholds(&ge, &current, Some(&baseline))
                .unwrap()
                .passed()
        );
        assert!(
            !evaluate_thresholds(&eq, &current, Some(&baseline))
                .unwrap()
                .passed()
        );
    }
}
