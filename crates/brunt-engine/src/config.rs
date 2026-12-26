use std::time::Duration;

use brunt_http::ClientConfig;

use crate::EngineError;

/// Load generation strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadModel {
    /// Every virtual user sends its next request as soon as it has the
    /// response to the previous one.
    FixedConcurrency { vus: usize },
    /// Requests are due at a constant rate no matter how fast the responses
    /// arrive. In a plan with several steps, the rate counts every step.
    FixedRate { rps: u64, max_vus: usize },
}

impl LoadModel {
    /// Number of virtual users taking part.
    pub fn vus(self) -> usize {
        match self {
            Self::FixedConcurrency { vus } => vus,
            Self::FixedRate { max_vus, .. } => max_vus,
        }
    }
}

/// Configuration for a load test execution.
#[derive(Debug, Clone)]
pub struct LoadConfig {
    pub model: LoadModel,
    /// Measured time, not including the warmup.
    pub duration: Duration,
    pub warmup: Duration,
    /// Whether [`LoadModel::FixedRate`] times requests from when they were due
    /// rather than from when they were sent.
    pub correct_coordinated_omission: bool,
    /// Most recent failures to keep as samples.
    pub failure_samples: usize,
    /// Whether to remove secrets from failure samples.
    pub redact: bool,
    /// Transport settings. Hosts in `allow_hosts` are allowed in addition to
    /// those of the plan. `None` adds no hosts and does not lift the guard.
    pub client: ClientConfig,
}

impl LoadConfig {
    /// Settings without a warmup and with defaults for everything else.
    pub fn new(model: LoadModel, duration: Duration) -> Self {
        Self {
            model,
            duration,
            warmup: Duration::ZERO,
            correct_coordinated_omission: true,
            failure_samples: 100,
            redact: true,
            client: ClientConfig::default(),
        }
    }

    pub(crate) fn validate(&self) -> Result<(), EngineError> {
        let problem = if self.model.vus() == 0 {
            "at least one virtual user is needed"
        } else if matches!(self.model, LoadModel::FixedRate { rps: 0, .. }) {
            "the rate must be at least one request per second"
        } else if self.duration.is_zero() {
            "the duration must not be zero"
        } else {
            return Ok(());
        };
        Err(EngineError::InvalidConfig(problem))
    }
}
