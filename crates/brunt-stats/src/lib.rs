//! Latency histogram aggregation, error classification, and redacted failure
//! sample retention.

/// Categorized failure reason so errors never pollute success latency histograms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    Timeout,
    Connect,
    Tls,
    HttpStatus,
    Assertion,
}

/// Snapshot of aggregate counters for a running or completed test.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SummaryCounts {
    pub ok: u64,
    pub failed: u64,
}
