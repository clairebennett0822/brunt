use std::path::PathBuf;

use brunt_http::HttpError;

/// Reason a load test could not start or had to be aborted.
///
/// Failed requests do not abort a test, they are part of its results.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("invalid load settings: {0}")]
    InvalidConfig(&'static str),
    #[error(
        "refusing to send load to {host}: allow it with `--allow-host {host}` \
         or `allow_hosts` in brunt.yml"
    )]
    HostNotAllowed { host: String },
    #[error("setup step `{step}` failed: {message}")]
    Setup { step: String, message: String },
    /// No step of the plan can be sent, so there is nothing to measure.
    #[error("could not send step `{step}`: {message}")]
    NothingToSend { step: String, message: String },
    #[error("no step of the test is defined in {}", .0.display())]
    UnknownStep(PathBuf),
    #[error(transparent)]
    Client(HttpError),
}
