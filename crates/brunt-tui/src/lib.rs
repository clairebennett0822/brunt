//! Live `ratatui` terminal dashboard and interactive failure inspector.
//!
//! This is the only crate in the workspace allowed to depend on terminal UI
//! libraries so all core crates remain headlessly testable.

use brunt_stats::SummaryCounts;

/// Minimal header state rendered by the live dashboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DashboardHeader {
    pub scenario: String,
    pub counts: SummaryCounts,
}
