use std::path::Path;

use brunt_collection::Assertion;
use brunt_http::HttpResponse;
use serde_json::Value;

use crate::error::{Diagnostic, DiagnosticKind};
use crate::jsonq::{ExtractedValue, ResponseExpr, evaluate_response_expr, parse_response_expr};
use crate::template::{extract_placeholders, render_template};
use crate::vars::VarStore;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AssertionOp {
    Eq,
    Neq,
    Gt,
    Gte,
    Lt,
    Lte,
    Contains,
    NotContains,
    StartsWith,
    EndsWith,
    In,
    NotIn,
    Length,
    IsDefined,
    IsUndefined,
    IsNull,
    IsNotNull,
    IsEmpty,
    IsNotEmpty,
    IsTruthy,
    IsFalsy,
    IsNumber,
    IsString,
    IsBoolean,
    IsArray,
    IsJson,
}

impl AssertionOp {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "eq" | "==" | "===" => Some(Self::Eq),
            "neq" | "!=" | "!==" => Some(Self::Neq),
            "gt" | ">" => Some(Self::Gt),
            "gte" | ">=" => Some(Self::Gte),
            "lt" | "<" => Some(Self::Lt),
            "lte" | "<=" => Some(Self::Lte),
            "contains" => Some(Self::Contains),
            "notcontains" | "not-contains" | "not_contains" => Some(Self::NotContains),
            "startswith" | "starts-with" | "starts_with" => Some(Self::StartsWith),
            "endswith" | "ends-with" | "ends_with" => Some(Self::EndsWith),
            "in" => Some(Self::In),
            "notin" | "not-in" | "not_in" => Some(Self::NotIn),
            "length" => Some(Self::Length),
            "isdefined" | "is-defined" | "is_defined" => Some(Self::IsDefined),
            "isundefined" | "is-undefined" | "is_undefined" => Some(Self::IsUndefined),
            "isnull" | "is-null" | "is_null" => Some(Self::IsNull),
            "isnotnull" | "is-not-null" | "is_not_null" | "notnull" => Some(Self::IsNotNull),
            "isempty" | "is-empty" | "is_empty" => Some(Self::IsEmpty),
            "isnotempty" | "is-not-empty" | "is_not_empty" => Some(Self::IsNotEmpty),
            "istruthy" | "is-truthy" | "is_truthy" => Some(Self::IsTruthy),
            "isfalsy" | "is-falsy" | "is_falsy" => Some(Self::IsFalsy),
            "isnumber" | "is-number" | "is_number" => Some(Self::IsNumber),
            "isstring" | "is-string" | "is_string" => Some(Self::IsString),
            "isboolean" | "is-boolean" | "is_boolean" => Some(Self::IsBoolean),
            "isarray" | "is-array" | "is_array" => Some(Self::IsArray),
            "isjson" | "is-json" | "is_json" => Some(Self::IsJson),
            _ => None,
        }
    }
}

/// Compiled declarative response assertion ready for evaluation against [`HttpResponse`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledAssertion {
    pub raw_expression: String,
    pub raw_operator: String,
    pub expected_template: String,
    pub(crate) expr: ResponseExpr,
    pub(crate) op: AssertionOp,
    pub line: Option<usize>,
}

/// Outcome of evaluating a single [`CompiledAssertion`] against a response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssertionResult {
    pub expression: String,
    pub operator: String,
    pub expected: String,
    pub actual: Option<String>,
    pub passed: bool,
    pub message: String,
    pub line: Option<usize>,
}

impl CompiledAssertion {
    pub(crate) fn referenced_vars(&self) -> Vec<String> {
        extract_placeholders(&self.expected_template)
    }

    /// Evaluates this assertion against `response`, rendering any `{{var}}` templates
    /// inside the expected value against `vars`.
    pub fn evaluate(
        &self,
        response: &HttpResponse,
        parsed_body: Option<&Value>,
        vars: &VarStore,
    ) -> AssertionResult {
        let expected = match render_template(&self.expected_template, vars) {
            Ok(val) => val,
            Err(err) => {
                return AssertionResult {
                    expression: self.raw_expression.clone(),
                    operator: self.raw_operator.clone(),
                    expected: self.expected_template.clone(),
                    actual: None,
                    passed: false,
                    message: format!("failed to render assertion expectation: {err}"),
                    line: self.line,
                };
            }
        };

        let extracted = evaluate_response_expr(&self.expr, response, parsed_body);
        let actual_display = extracted.as_ref().map(ExtractedValue::to_var_string);
        let passed = eval_op(self.op, extracted.as_ref(), &expected);
        let message = if passed {
            format!(
                "{} {} {}",
                self.raw_expression,
                self.raw_operator,
                if expected.is_empty() {
                    "(ok)".to_owned()
                } else {
                    expected.clone()
                }
            )
        } else {
            let actual_str = actual_display
                .as_deref()
                .map(|s| format!("{s:?}"))
                .unwrap_or_else(|| "<missing>".to_owned());
            if expected.is_empty() {
                format!(
                    "assertion failed: `{}` {} (actual: {actual_str})",
                    self.raw_expression, self.raw_operator
                )
            } else {
                format!(
                    "assertion failed: `{}` {} {:?} (actual: {actual_str})",
                    self.raw_expression, self.raw_operator, expected
                )
            }
        };

        AssertionResult {
            expression: self.raw_expression.clone(),
            operator: self.raw_operator.clone(),
            expected,
            actual: actual_display,
            passed,
            message,
            line: self.line,
        }
    }
}

pub(crate) fn compile_assertion(
    assertion: &Assertion,
    file: Option<&Path>,
) -> Result<Option<CompiledAssertion>, Diagnostic> {
    if assertion.disabled {
        return Ok(None);
    }

    let expr = parse_response_expr(&assertion.expression).map_err(|reason| {
        Diagnostic::error(
            DiagnosticKind::UnsupportedAssertion,
            file,
            assertion.line,
            format!(
                "unsupported assertion expression `{}`: {reason}",
                assertion.expression
            ),
        )
    })?;

    let Some(op) = AssertionOp::parse(&assertion.operator) else {
        return Err(Diagnostic::error(
            DiagnosticKind::UnsupportedAssertion,
            file,
            assertion.line,
            format!(
                "unsupported assertion operator `{}` on `{}`",
                assertion.operator, assertion.expression
            ),
        ));
    };

    Ok(Some(CompiledAssertion {
        raw_expression: assertion.expression.clone(),
        raw_operator: assertion.operator.clone(),
        expected_template: assertion.value.clone(),
        expr,
        op,
        line: assertion.line,
    }))
}

fn eval_op(op: AssertionOp, actual: Option<&ExtractedValue>, expected: &str) -> bool {
    match op {
        AssertionOp::Eq => actual.is_some_and(|v| values_equal(v, expected)),
        AssertionOp::Neq => actual.is_some_and(|v| !values_equal(v, expected)),
        AssertionOp::Gt => compare_numbers(actual, expected, |a, b| a > b),
        AssertionOp::Gte => compare_numbers(actual, expected, |a, b| a >= b),
        AssertionOp::Lt => compare_numbers(actual, expected, |a, b| a < b),
        AssertionOp::Lte => compare_numbers(actual, expected, |a, b| a <= b),
        AssertionOp::Contains => actual.is_some_and(|v| value_contains(v, expected)),
        AssertionOp::NotContains => actual.is_some_and(|v| !value_contains(v, expected)),
        AssertionOp::StartsWith => actual.is_some_and(|v| v.to_var_string().starts_with(expected)),
        AssertionOp::EndsWith => actual.is_some_and(|v| v.to_var_string().ends_with(expected)),
        AssertionOp::In => actual.is_some_and(|v| value_in_list(v, expected)),
        AssertionOp::NotIn => actual.is_some_and(|v| !value_in_list(v, expected)),
        AssertionOp::Length => {
            let Ok(expected_len) = expected.trim().parse::<usize>() else {
                return false;
            };
            actual.and_then(value_length) == Some(expected_len)
        }
        AssertionOp::IsDefined => actual.is_some(),
        AssertionOp::IsUndefined => actual.is_none(),
        AssertionOp::IsNull => matches!(actual, Some(ExtractedValue::Json(Value::Null))),
        AssertionOp::IsNotNull => {
            actual.is_some() && !matches!(actual, Some(ExtractedValue::Json(Value::Null)))
        }
        AssertionOp::IsEmpty => match actual {
            None => true,
            Some(ExtractedValue::Json(Value::Null)) => true,
            Some(ExtractedValue::Json(Value::String(s))) | Some(ExtractedValue::Text(s)) => {
                s.is_empty()
            }
            Some(ExtractedValue::Json(Value::Array(a))) => a.is_empty(),
            Some(ExtractedValue::Json(Value::Object(m))) => m.is_empty(),
            _ => false,
        },
        AssertionOp::IsNotEmpty => !eval_op(AssertionOp::IsEmpty, actual, expected),
        AssertionOp::IsTruthy => is_truthy(actual),
        AssertionOp::IsFalsy => !is_truthy(actual),
        AssertionOp::IsNumber => matches!(
            actual,
            Some(ExtractedValue::Number(_)) | Some(ExtractedValue::Json(Value::Number(_)))
        ),
        AssertionOp::IsString => matches!(
            actual,
            Some(ExtractedValue::Text(_)) | Some(ExtractedValue::Json(Value::String(_)))
        ),
        AssertionOp::IsBoolean => matches!(actual, Some(ExtractedValue::Json(Value::Bool(_)))),
        AssertionOp::IsArray => matches!(actual, Some(ExtractedValue::Json(Value::Array(_)))),
        AssertionOp::IsJson => matches!(
            actual,
            Some(ExtractedValue::Json(Value::Object(_) | Value::Array(_)))
        ),
    }
}

fn values_equal(actual: &ExtractedValue, expected: &str) -> bool {
    let trimmed = expected.trim();
    if let (Some(a), Ok(b)) = (actual.as_f64(), trimmed.parse::<f64>()) {
        if b.is_finite() {
            return (a - b).abs() <= f64::EPSILON * a.abs().max(b.abs()).max(1.0);
        }
    }
    if let ExtractedValue::Json(Value::Bool(b)) = actual {
        if trimmed.eq_ignore_ascii_case("true") {
            return *b;
        }
        if trimmed.eq_ignore_ascii_case("false") {
            return !*b;
        }
    }
    if let ExtractedValue::Json(Value::Null) = actual {
        if trimmed.eq_ignore_ascii_case("null") {
            return true;
        }
    }
    actual.to_var_string() == expected
}

fn compare_numbers(
    actual: Option<&ExtractedValue>,
    expected: &str,
    cmp: impl FnOnce(f64, f64) -> bool,
) -> bool {
    let Some(a) = actual.and_then(ExtractedValue::as_f64) else {
        return false;
    };
    let Ok(b) = expected.trim().parse::<f64>() else {
        return false;
    };
    b.is_finite() && cmp(a, b)
}

fn value_contains(actual: &ExtractedValue, expected: &str) -> bool {
    match actual {
        ExtractedValue::Json(Value::Array(items)) => items
            .iter()
            .any(|item| values_equal(&ExtractedValue::Json(item.clone()), expected)),
        ExtractedValue::Json(Value::Object(map)) => map.contains_key(expected),
        _ => actual.to_var_string().contains(expected),
    }
}

fn value_in_list(actual: &ExtractedValue, expected: &str) -> bool {
    let trimmed = expected.trim();
    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(trimmed) {
            return items.iter().any(|item| {
                let s = ExtractedValue::Json(item.clone()).to_var_string();
                values_equal(actual, &s)
            });
        }
    }
    trimmed
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .any(|candidate| values_equal(actual, candidate))
}

fn value_length(actual: &ExtractedValue) -> Option<usize> {
    match actual {
        ExtractedValue::Json(Value::Array(a)) => Some(a.len()),
        ExtractedValue::Json(Value::Object(m)) => Some(m.len()),
        ExtractedValue::Json(Value::String(s)) | ExtractedValue::Text(s) => Some(s.chars().count()),
        _ => None,
    }
}

fn is_truthy(actual: Option<&ExtractedValue>) -> bool {
    match actual {
        None => false,
        Some(ExtractedValue::Json(Value::Null)) => false,
        Some(ExtractedValue::Json(Value::Bool(b))) => *b,
        Some(ExtractedValue::Json(Value::Number(n))) => n.as_f64().is_some_and(|v| v != 0.0),
        Some(ExtractedValue::Number(n)) => *n != 0.0 && !n.is_nan(),
        Some(ExtractedValue::Json(Value::String(s))) | Some(ExtractedValue::Text(s)) => {
            !s.is_empty()
        }
        Some(ExtractedValue::Json(Value::Array(_) | Value::Object(_))) => true,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use brunt_http::{Bytes, HeaderMap, HeaderValue, PhaseTimings, StatusCode, Url, Version};

    use super::*;

    fn mock_response(status: u16, body: &str) -> HttpResponse {
        let mut headers = HeaderMap::new();
        headers.insert(
            "content-type",
            HeaderValue::from_static("application/json; charset=utf-8"),
        );
        HttpResponse {
            url: Url::parse("https://api.example.com/orders").unwrap(),
            status: StatusCode::from_u16(status).unwrap(),
            version: Version::HTTP_11,
            headers,
            body: Bytes::from(body.to_owned()),
            timings: PhaseTimings {
                total: Duration::from_millis(42),
                ..PhaseTimings::default()
            },
            connection_reused: false,
            redirects: Vec::new(),
        }
    }

    #[test]
    fn evaluates_numeric_string_array_and_presence_assertions() {
        let resp = mock_response(
            201,
            r#"{"id":"ord-7","total":49.5,"ok":true,"tags":["fast","web"],"meta":null}"#,
        );
        let parsed: Option<Value> = serde_json::from_slice(&resp.body).ok();
        let mut vars = VarStore::new();
        vars.set("expectedId", "ord-7");

        let cases = [
            ("res.status", "eq", "201", true),
            ("res.status", "in", "[200, 201]", true),
            ("res.responseTime", "lt", "100", true),
            (
                "res.headers['content-type']",
                "contains",
                "application/json",
                true,
            ),
            ("res.body.id", "eq", "{{expectedId}}", true),
            ("res.body.total", "gte", "49.5", true),
            ("res.body.ok", "isBoolean", "", true),
            ("res.body.tags", "contains", "web", true),
            ("res.body.tags", "length", "2", true),
            ("res.body.meta", "isNull", "", true),
            ("res.body.missing", "isUndefined", "", true),
            ("res.body.id", "eq", "wrong", false),
        ];

        for (expr, op, value, expected_pass) in cases {
            let compiled = compile_assertion(
                &Assertion {
                    expression: expr.to_owned(),
                    operator: op.to_owned(),
                    value: value.to_owned(),
                    disabled: false,
                    line: Some(10),
                },
                None,
            )
            .unwrap()
            .unwrap();
            let result = compiled.evaluate(&resp, parsed.as_ref(), &vars);
            assert_eq!(
                result.passed, expected_pass,
                "{expr} {op} {value}: {}",
                result.message
            );
        }
    }

    #[test]
    fn rejects_unknown_assertion_operator_at_compile_time() {
        let diag = compile_assertion(
            &Assertion {
                expression: "res.body.id".to_owned(),
                operator: "matches".to_owned(),
                value: "^ord-".to_owned(),
                disabled: false,
                line: Some(15),
            },
            Some(Path::new("order.yml")),
        )
        .unwrap_err();
        assert_eq!(diag.kind, DiagnosticKind::UnsupportedAssertion);
        assert_eq!(diag.file, "order.yml");
        assert_eq!(diag.line, Some(15));
    }
}
