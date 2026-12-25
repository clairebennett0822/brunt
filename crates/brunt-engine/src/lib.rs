//! Virtual user scheduler supporting fixed concurrency and fixed arrival rate
//! with coordinated omission correction enabled by default.

use std::time::Duration;

use brunt_http::is_runnable;
use brunt_plan::ExecutionPlan;
use brunt_stats::SummaryCounts;

/// Load generation strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadModel {
    FixedConcurrency { vus: usize },
    FixedRate { rps: u64, max_vus: usize },
}

/// Configuration for a load test execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadConfig {
    pub model: LoadModel,
    pub duration: Duration,
    pub warmup: Duration,
}

/// Placeholder readiness check tying `brunt-plan`, `brunt-http`, and `brunt-stats`.
pub fn can_start(plan: &ExecutionPlan) -> Option<SummaryCounts> {
    is_runnable(plan).then(SummaryCounts::default)
}
