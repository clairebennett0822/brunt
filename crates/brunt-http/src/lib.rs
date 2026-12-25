//! Single shared HTTP/1.1 & HTTP/2 transport used by both `brunt send` and
//! `brunt load` so debugging and load testing always execute identically.

use std::time::Duration;

use brunt_plan::ExecutionPlan;

/// Per-phase request timings captured by the shared transport.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PhaseTimings {
    pub dns: Duration,
    pub connect: Duration,
    pub tls: Duration,
    pub ttfb: Duration,
    pub total: Duration,
}

/// Validates that an execution plan contains at least one runnable request.
pub fn is_runnable(plan: &ExecutionPlan) -> bool {
    !plan.steps.is_empty()
}
