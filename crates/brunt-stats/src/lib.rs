//! Latency histogram aggregation, error classification, and redacted failure
//! sample retention.
//!
//! Every worker records into its own [`Stats`] and [`FailureSamples`] without
//! locking. Merging them gives the same result as recording everything in one
//! place, so workers can hand over what they have at any time:
//!
//! ```
//! use std::time::Duration;
//! use brunt_stats::{ErrorKind, Stats};
//!
//! let mut worker = Stats::default();
//! worker.record_success(Duration::from_millis(20));
//! worker.record_failure(ErrorKind::Timeout);
//!
//! let mut total = Stats::default();
//! total.merge(&std::mem::take(&mut worker));
//! assert_eq!(total.counts().ok, 1);
//! assert_eq!(total.counts().failed, 1);
//! ```

mod redact;
mod sample;
mod stats;

pub use sample::{
    BodySample, FailureSample, FailureSamples, RequestSample, ResponseSample, redact_text,
};
pub use stats::{ErrorKind, Stats, SummaryCounts};
