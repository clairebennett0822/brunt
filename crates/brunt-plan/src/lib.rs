//! Compiles parsed collections into executable plans and runs pre-flight
//! compatibility checks before any traffic is generated.

use brunt_collection::RequestSpec;

/// Diagnostic produced during pre-flight collection validation (`brunt check`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub file: String,
    pub line: Option<usize>,
    pub message: String,
}

/// Compiled execution plan ready for either single-send or load execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionPlan {
    pub setup: Vec<RequestSpec>,
    pub steps: Vec<RequestSpec>,
}

impl ExecutionPlan {
    pub fn single(request: RequestSpec) -> Self {
        Self {
            setup: Vec::new(),
            steps: vec![request],
        }
    }
}
