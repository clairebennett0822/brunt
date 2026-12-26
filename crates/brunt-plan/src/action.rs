use std::path::{Path, PathBuf};

use brunt_collection::{ActionPhase, RuntimeAction};
use brunt_http::HttpResponse;
use serde_json::Value;

use crate::error::{Diagnostic, DiagnosticKind, PlanError};
use crate::jsonq::{ResponseExpr, evaluate_response_expr, parse_response_expr};
use crate::template::{extract_placeholders, render_template};
use crate::vars::VarStore;

/// How a compiled [`CompiledAction`] computes the value to assign.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ActionValueSource {
    /// Static literal value (e.g. from a lowered JS literal) assigned verbatim without template expansion.
    Literal(String),
    /// Declarative string template rendered against the VU's [`VarStore`].
    Template(String),
    /// Value extracted from the [`HttpResponse`] (JSON path, header, status, etc.).
    Response(ResponseExpr),
}

/// Native Rust representation of a validated `runtime.actions` entry or a
/// statically lowered Tier-2 `bru.setVar` / `bru.setEnvVar` statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledAction {
    pub phase: ActionPhase,
    pub target_var: String,
    pub scope: Option<String>,
    pub(crate) source: ActionValueSource,
    /// `true` when produced by statically translating a Tier-2 JS script.
    pub lowered_from_script: bool,
    pub source_file: Option<PathBuf>,
    pub line: Option<usize>,
}

/// Result of executing one [`CompiledAction`] during request preparation or
/// response handling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionOutcome {
    pub variable: String,
    /// Assigned string value, or `None` when the selector did not match the response.
    pub value: Option<String>,
    pub line: Option<usize>,
}

impl CompiledAction {
    /// Returns template variable names referenced by this action's value (if templated).
    pub(crate) fn referenced_vars(&self) -> Vec<String> {
        match &self.source {
            ActionValueSource::Template(tmpl) => extract_placeholders(tmpl),
            ActionValueSource::Literal(_) | ActionValueSource::Response(_) => Vec::new(),
        }
    }

    /// Executes a `before-request` action against `vars`.
    pub(crate) fn execute_before(&self, vars: &mut VarStore) -> Result<ActionOutcome, PlanError> {
        match &self.source {
            ActionValueSource::Literal(val) => {
                vars.set(self.target_var.clone(), val.clone());
                Ok(ActionOutcome {
                    variable: self.target_var.clone(),
                    value: Some(val.clone()),
                    line: self.line,
                })
            }
            ActionValueSource::Template(tmpl) => {
                let rendered = render_template(tmpl, vars)?;
                vars.set(self.target_var.clone(), rendered.clone());
                Ok(ActionOutcome {
                    variable: self.target_var.clone(),
                    value: Some(rendered),
                    line: self.line,
                })
            }
            ActionValueSource::Response(_) => Ok(ActionOutcome {
                variable: self.target_var.clone(),
                value: None,
                line: self.line,
            }),
        }
    }

    /// Executes an `after-response` action against `response` and `vars`.
    pub(crate) fn execute_after(
        &self,
        response: &HttpResponse,
        parsed_body: Option<&Value>,
        vars: &mut VarStore,
    ) -> ActionOutcome {
        let value = match &self.source {
            ActionValueSource::Literal(val) => Some(val.clone()),
            ActionValueSource::Template(tmpl) => render_template(tmpl, vars).ok(),
            ActionValueSource::Response(expr) => {
                evaluate_response_expr(expr, response, parsed_body).map(|v| v.to_var_string())
            }
        };
        if let Some(ref v) = value {
            vars.set(self.target_var.clone(), v.clone());
        }
        ActionOutcome {
            variable: self.target_var.clone(),
            value,
            line: self.line,
        }
    }
}

/// Compiles a declarative OpenCollection [`RuntimeAction`] into a [`CompiledAction`],
/// emitting an explicit diagnostic on any unsupported action type, phase, or selector.
pub(crate) fn compile_declarative_action(
    action: &RuntimeAction,
    fallback_file: Option<&Path>,
) -> Result<Option<CompiledAction>, Diagnostic> {
    if action.disabled {
        return Ok(None);
    }

    let file = action.source_file.as_deref().or(fallback_file);
    let action_type = action.action_type.trim().to_ascii_lowercase();
    if action_type != "set-variable" && action_type != "set_variable" {
        return Err(Diagnostic::error(
            DiagnosticKind::UnsupportedAction,
            file,
            action.line,
            format!(
                "unsupported runtime action type `{}` (only `set-variable` is supported)",
                action.action_type
            ),
        ));
    }

    match &action.phase {
        ActionPhase::BeforeRequest | ActionPhase::AfterResponse => {}
        ActionPhase::Other(other) => {
            return Err(Diagnostic::error(
                DiagnosticKind::UnsupportedAction,
                file,
                action.line,
                format!(
                    "unsupported runtime action phase `{other}` (expected `before-request` or `after-response`)"
                ),
            ));
        }
    }

    let Some(variable) = action
        .variable
        .as_ref()
        .filter(|v| !v.name.trim().is_empty())
    else {
        return Err(Diagnostic::error(
            DiagnosticKind::UnsupportedAction,
            file,
            action.line,
            "`set-variable` action is missing a target variable name",
        ));
    };

    let source = if let Some(selector) = &action.selector {
        if action.phase == ActionPhase::BeforeRequest {
            return Err(Diagnostic::error(
                DiagnosticKind::UnsupportedAction,
                file,
                action.line,
                "`before-request` action cannot read a response selector",
            ));
        }
        let method = selector.method.trim().to_ascii_lowercase();
        let expr = match method.as_str() {
            "jsonq" | "jsonpath" | "json" | "" => parse_response_expr(&selector.expression)
                .map_err(|reason| {
                    Diagnostic::error(
                        DiagnosticKind::UnsupportedAction,
                        file,
                        action.line,
                        format!(
                            "invalid `jsonq` selector `{}`: {reason}",
                            selector.expression
                        ),
                    )
                })?,
            "header" => {
                let header_name = selector.expression.trim();
                if header_name.is_empty() {
                    return Err(Diagnostic::error(
                        DiagnosticKind::UnsupportedAction,
                        file,
                        action.line,
                        "`header` selector expression cannot be empty",
                    ));
                }
                ResponseExpr::Header(header_name.to_owned())
            }
            "status" => ResponseExpr::Status,
            "body" | "text" => ResponseExpr::RawBody,
            other => {
                return Err(Diagnostic::error(
                    DiagnosticKind::UnsupportedAction,
                    file,
                    action.line,
                    format!(
                        "unsupported action selector method `{other}` (supported: `jsonq`, `header`, `status`, `text`)"
                    ),
                ));
            }
        };
        ActionValueSource::Response(expr)
    } else if let Some(value) = &action.value {
        ActionValueSource::Template(value.clone())
    } else {
        return Err(Diagnostic::error(
            DiagnosticKind::UnsupportedAction,
            file,
            action.line,
            "`set-variable` action must specify either `selector` or `value`",
        ));
    };

    Ok(Some(CompiledAction {
        phase: action.phase.clone(),
        target_var: variable.name.trim().to_owned(),
        scope: variable.scope.clone(),
        source,
        lowered_from_script: false,
        source_file: file.map(Path::to_path_buf),
        line: action.line,
    }))
}
