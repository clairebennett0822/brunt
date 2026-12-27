use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

/// Severity of a pre-flight validation diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiagnosticSeverity {
    Error,
    Warning,
}

/// Machine-readable category for pre-flight diagnostics (`brunt check`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiagnosticKind {
    UnsupportedFormat,
    EmptyCollection,
    UnsupportedRequestType,
    UnsupportedAuth,
    UnsupportedBody,
    UnsupportedScript,
    UnsupportedAction,
    UnsupportedAssertion,
    UnsupportedDynamicVariable,
    MissingVariable,
    MissingSecretVariable,
    VariableCycle,
    InvalidMethod,
    InvalidUrl,
    InvalidHeader,
    UnknownEnvironment,
    MissingScenario,
    MissingScenarioStep,
    MissingMultipartFile,
    ParseError,
    ParseWarning,
}

impl DiagnosticKind {
    /// Returns a stable snake_case identifier for JSON diagnostics and CLI output.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnsupportedFormat => "unsupported_format",
            Self::EmptyCollection => "empty_collection",
            Self::UnsupportedRequestType => "unsupported_request_type",
            Self::UnsupportedAuth => "unsupported_auth",
            Self::UnsupportedBody => "unsupported_body",
            Self::UnsupportedScript => "unsupported_script",
            Self::UnsupportedAction => "unsupported_action",
            Self::UnsupportedAssertion => "unsupported_assertion",
            Self::UnsupportedDynamicVariable => "unsupported_dynamic_variable",
            Self::MissingVariable => "missing_variable",
            Self::MissingSecretVariable => "missing_secret_variable",
            Self::VariableCycle => "variable_cycle",
            Self::InvalidMethod => "invalid_method",
            Self::InvalidUrl => "invalid_url",
            Self::InvalidHeader => "invalid_header",
            Self::UnknownEnvironment => "unknown_environment",
            Self::MissingScenario => "missing_scenario",
            Self::MissingScenarioStep => "missing_scenario_step",
            Self::MissingMultipartFile => "missing_multipart_file",
            Self::ParseError => "parse_error",
            Self::ParseWarning => "parse_warning",
        }
    }
}

/// Diagnostic produced during pre-flight collection validation (`brunt check`)
/// or plan compilation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: DiagnosticSeverity,
    pub kind: DiagnosticKind,
    pub file: String,
    pub line: Option<usize>,
    pub message: String,
}

impl Diagnostic {
    pub fn error(
        kind: DiagnosticKind,
        file: Option<&Path>,
        line: Option<usize>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            severity: DiagnosticSeverity::Error,
            kind,
            file: format_source_path(file),
            line,
            message: message.into(),
        }
    }

    pub fn warning(
        kind: DiagnosticKind,
        file: Option<&Path>,
        line: Option<usize>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            severity: DiagnosticSeverity::Warning,
            kind,
            file: format_source_path(file),
            line,
            message: message.into(),
        }
    }

    pub fn is_error(&self) -> bool {
        self.severity == DiagnosticSeverity::Error
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let level = match self.severity {
            DiagnosticSeverity::Error => "error",
            DiagnosticSeverity::Warning => "warning",
        };
        if let Some(line) = self.line {
            write!(f, "{level}: {}:{line}: {}", self.file, self.message)
        } else {
            write!(f, "{level}: {}: {}", self.file, self.message)
        }
    }
}

/// Per-request compatibility status reported by `brunt check`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestStatus {
    /// Request can be compiled and executed cleanly by `brunt`.
    Loadable,
    /// Request uses only supported features, but requires local variable or secret values
    /// (via `--env`, `--var`, or process environment variables).
    MissingVariables,
    /// Request has one or more unsupported features or structural errors
    /// (unsupported script, auth, body, request type, assertion, parse error, etc.).
    Unsupported,
}

/// Pre-flight check result for a single request in a collection or standalone file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestCheck {
    pub name: String,
    pub source_path: Option<PathBuf>,
    pub status: RequestStatus,
    /// Number of simple `bru.setVar` / `bru.setEnvVar` script statements lowered to native actions.
    pub lowered_scripts: usize,
    pub diagnostics: Vec<Diagnostic>,
}

impl RequestCheck {
    pub fn is_loadable(&self) -> bool {
        self.status == RequestStatus::Loadable
    }

    pub fn is_missing_variables(&self) -> bool {
        self.status == RequestStatus::MissingVariables
    }

    pub fn is_unsupported(&self) -> bool {
        self.status == RequestStatus::Unsupported
    }

    pub fn error_count(&self) -> usize {
        self.diagnostics.iter().filter(|d| d.is_error()).count()
    }
}

/// Aggregate pre-flight report returned by `check_collection`, `check_scenario`,
/// and `check_loaded_request`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckReport {
    pub requests: Vec<RequestCheck>,
    /// Collection- or scenario-level diagnostics not tied to a single request
    /// (e.g., unknown environment, missing scenario step, YAML parse warnings).
    pub global_diagnostics: Vec<Diagnostic>,
}

impl CheckReport {
    pub fn loadable_count(&self) -> usize {
        self.requests.iter().filter(|r| r.is_loadable()).count()
    }

    pub fn missing_variables_count(&self) -> usize {
        self.requests
            .iter()
            .filter(|r| r.is_missing_variables())
            .count()
    }

    pub fn unsupported_count(&self) -> usize {
        self.requests.iter().filter(|r| r.is_unsupported()).count()
    }

    /// Returns all diagnostics (global + per-request) in deterministic order.
    pub fn diagnostics(&self) -> Vec<&Diagnostic> {
        let mut out: Vec<&Diagnostic> = self.global_diagnostics.iter().collect();
        for req in &self.requests {
            out.extend(req.diagnostics.iter());
        }
        out
    }

    /// Returns all error-severity diagnostics.
    pub fn errors(&self) -> Vec<&Diagnostic> {
        self.diagnostics()
            .into_iter()
            .filter(|d| d.is_error())
            .collect()
    }

    /// Returns all warning-severity diagnostics.
    pub fn warnings(&self) -> Vec<&Diagnostic> {
        self.diagnostics()
            .into_iter()
            .filter(|d| !d.is_error())
            .collect()
    }

    pub fn is_ok(&self) -> bool {
        self.errors().is_empty()
    }
}

/// Errors returned while compiling an execution plan or materializing a request.
#[derive(Debug, thiserror::Error)]
pub enum PlanError {
    #[error("{}", format_diagnostics(.0))]
    PreFlightFailed(Vec<Diagnostic>),

    #[error("missing variable `{{{name}}}`")]
    MissingVariable { name: String },

    #[error("cyclic variable reference involving `{{{name}}}`")]
    VariableCycle { name: String },

    #[error("invalid HTTP method `{method}`: {message}")]
    InvalidMethod { method: String, message: String },

    #[error("invalid URL `{url}`: {message}")]
    InvalidUrl { url: String, message: String },

    #[error("invalid HTTP header `{name}`: {message}")]
    InvalidHeader { name: String, message: String },

    #[error("failed to read multipart file {}: {source}", path.display())]
    MultipartFileIo {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error(transparent)]
    Http(#[from] brunt_http::HttpError),
}

impl PlanError {
    /// Returns the underlying pre-flight diagnostics when compilation failed validation.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        match self {
            Self::PreFlightFailed(diags) => diags,
            _ => &[],
        }
    }
}

fn format_diagnostics(diags: &[Diagnostic]) -> String {
    if diags.is_empty() {
        return "pre-flight validation failed".to_owned();
    }
    let mut out = String::new();
    for (i, d) in diags.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&d.to_string());
    }
    out
}

pub(crate) fn format_source_path(path: Option<&Path>) -> String {
    path.map(|p| p.display().to_string())
        .unwrap_or_else(|| "<inline>".to_owned())
}
