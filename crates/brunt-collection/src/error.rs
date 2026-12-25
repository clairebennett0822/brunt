use std::fmt;
use std::io;
use std::path::PathBuf;

/// Errors returned when loading or parsing collections, requests, configs, or `curl` commands.
#[derive(Debug, thiserror::Error)]
pub enum CollectionError {
    #[error("could not read {}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("invalid YAML in {}{}: {message}", path.display(), format_line(*line))]
    Yaml {
        path: PathBuf,
        line: Option<usize>,
        message: String,
    },

    #[error("collection root not found at {}", path.display())]
    MissingRoot { path: PathBuf },

    #[error("invalid request in {}: {message}", path.display())]
    InvalidRequest { path: PathBuf, message: String },

    #[error("invalid brunt.yml in {}: {message}", path.display())]
    InvalidConfig { path: PathBuf, message: String },

    #[error("invalid curl command: {0}")]
    InvalidCurl(String),
}

fn format_line(line: Option<usize>) -> String {
    match line {
        Some(n) => format!(":{n}"),
        None => String::new(),
    }
}

/// Non-fatal warning emitted while parsing YAML files or `curl` commands.
///
/// Unknown YAML fields never cause collection loading to fail; instead they are
/// surfaced here with their file path, dotted field path, and 1-based line number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseWarning {
    pub file: Option<PathBuf>,
    pub line: Option<usize>,
    pub field: Option<String>,
    pub message: String,
}

impl ParseWarning {
    pub fn unknown_field(
        file: Option<PathBuf>,
        line: Option<usize>,
        field: impl Into<String>,
    ) -> Self {
        let field = field.into();
        let message = format!("unknown field `{field}` ignored");
        Self {
            file,
            line,
            field: Some(field),
            message,
        }
    }

    pub fn general(file: Option<PathBuf>, line: Option<usize>, message: impl Into<String>) -> Self {
        Self {
            file,
            line,
            field: None,
            message: message.into(),
        }
    }
}

impl fmt::Display for ParseWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(file) = &self.file {
            write!(f, "{}", file.display())?;
            if let Some(line) = self.line {
                write!(f, ":{line}")?;
            }
            write!(f, ": ")?;
        } else if let Some(line) = self.line {
            write!(f, "line {line}: ")?;
        }
        write!(f, "{}", self.message)
    }
}
