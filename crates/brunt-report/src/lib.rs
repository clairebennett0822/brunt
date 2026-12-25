//! Human-readable text/JSON report rendering, baseline comparison, and
//! `--fail-if` CI exit-code evaluation.

use brunt_stats::SummaryCounts;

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
