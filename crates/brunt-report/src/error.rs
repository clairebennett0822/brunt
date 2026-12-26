use std::path::PathBuf;

use thiserror::Error;

/// Errors returned while serializing, loading, comparing, or gating load reports.
#[derive(Debug, Error)]
pub enum ReportError {
    #[error("I/O error for `{path}`: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("JSON error ({context}): {source}")]
    Json {
        context: String,
        #[source]
        source: serde_json::Error,
    },

    #[error("unsupported report schema version {found} (supported: {supported})")]
    UnsupportedSchemaVersion { found: u32, supported: u32 },

    #[error("invalid threshold expression `{expression}`: {message}")]
    InvalidThreshold { expression: String, message: String },

    #[error("threshold `{expression}` requires a baseline report (--baseline)")]
    BaselineRequired { expression: String },
}
