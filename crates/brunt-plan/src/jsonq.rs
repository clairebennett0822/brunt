use brunt_http::HttpResponse;
use serde_json::Value;

/// Single step in a JSON object/array traversal path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PathSegment {
    Field(String),
    Index(usize),
}

/// Compiled response expression usable by declarative actions, lowered scripts,
/// and assertions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ResponseExpr {
    Status,
    StatusText,
    ResponseTimeMs,
    Url,
    Header(String),
    RawBody,
    BodyPath(Vec<PathSegment>),
}

/// Value extracted from an [`HttpResponse`] before converting to a string or
/// evaluating an assertion operator.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ExtractedValue {
    Json(Value),
    Text(String),
    Number(f64),
}

impl ExtractedValue {
    /// Formats an extracted value as a string suitable for `VarStore::set` or diagnostics.
    pub(crate) fn to_var_string(&self) -> String {
        match self {
            Self::Json(Value::String(s)) => s.clone(),
            Self::Json(Value::Number(n)) => n.to_string(),
            Self::Json(Value::Bool(b)) => b.to_string(),
            Self::Json(Value::Null) => "null".to_owned(),
            Self::Json(other) => other.to_string(),
            Self::Text(s) => s.clone(),
            Self::Number(n) => {
                if n.fract() == 0.0 && *n >= i64::MIN as f64 && *n <= i64::MAX as f64 {
                    format!("{}", *n as i64)
                } else {
                    n.to_string()
                }
            }
        }
    }

    pub(crate) fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(n) => Some(*n),
            Self::Json(Value::Number(n)) => n.as_f64(),
            Self::Text(s) | Self::Json(Value::String(s)) => {
                let parsed = s.trim().parse::<f64>().ok()?;
                parsed.is_finite().then_some(parsed)
            }
            _ => None,
        }
    }
}

/// Parses a response or jsonq expression such as:
/// - `res.status`, `res.statusText`, `res.responseTime`, `res.url`
/// - `res.headers.content-type`, `res.headers['x-request-id']`, `res.getHeader("x-token")`
/// - `res.body`, `res.body.token`, `res.body.items[0].id`, `res.getBody().token`
/// - `$.token`, `$.data.items[0].id`, `$['user-name']`, or bare `data.items[0].id`
pub(crate) fn parse_response_expr(raw: &str) -> Result<ResponseExpr, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("expression cannot be empty".to_owned());
    }

    match trimmed {
        "res.status" | "res.getStatus()" => return Ok(ResponseExpr::Status),
        "res.statusText" => return Ok(ResponseExpr::StatusText),
        "res.responseTime" | "res.getResponseTime()" => return Ok(ResponseExpr::ResponseTimeMs),
        "res.url" | "res.getUrl()" => return Ok(ResponseExpr::Url),
        "res.body" | "res.getBody()" | "$" => return Ok(ResponseExpr::BodyPath(Vec::new())),
        _ => {}
    }

    if let Some(rest) = trimmed.strip_prefix("res.getHeader(") {
        let Some(inner) = rest.strip_suffix(')') else {
            return Err(format!(
                "malformed `res.getHeader(...)` expression `{trimmed}`"
            ));
        };
        let header_name = parse_quoted_string(inner.trim())?;
        if header_name.is_empty() {
            return Err("header name cannot be empty".to_owned());
        }
        return Ok(ResponseExpr::Header(header_name));
    }

    if let Some(rest) = trimmed.strip_prefix("res.headers") {
        let header_name = parse_single_header_access(rest)?;
        return Ok(ResponseExpr::Header(header_name));
    }

    if let Some(rest) = trimmed.strip_prefix("res.getBody()") {
        if rest.is_empty() {
            return Ok(ResponseExpr::BodyPath(Vec::new()));
        }
        if !rest.starts_with('.') && !rest.starts_with('[') {
            return Err(format!("unsupported expression `{trimmed}`"));
        }
        let segments = parse_path_segments(rest)?;
        return Ok(ResponseExpr::BodyPath(segments));
    }

    if let Some(rest) = trimmed.strip_prefix("res.body") {
        if !rest.starts_with('.') && !rest.starts_with('[') {
            return Err(format!("unsupported expression `{trimmed}`"));
        }
        let segments = parse_path_segments(rest)?;
        return Ok(ResponseExpr::BodyPath(segments));
    }

    if let Some(rest) = trimmed.strip_prefix('$') {
        if rest.starts_with("..") {
            return Err(format!(
                "recursive descent `..` in `{trimmed}` is not supported"
            ));
        }
        if !rest.starts_with('.') && !rest.starts_with('[') {
            return Err(format!("unsupported jsonq expression `{trimmed}`"));
        }
        let segments = parse_path_segments(rest)?;
        return Ok(ResponseExpr::BodyPath(segments));
    }

    if trimmed.starts_with("res.") {
        return Err(format!("unsupported response expression `{trimmed}`"));
    }

    // Bare jsonq path (e.g. `data.items[0].id`).
    let segments = parse_path_segments(trimmed)?;
    Ok(ResponseExpr::BodyPath(segments))
}

fn parse_single_header_access(rest: &str) -> Result<String, String> {
    if let Some(dot) = rest.strip_prefix('.') {
        let name = dot.trim();
        if name.is_empty() || name.contains(['.', '[', ']', '(', ')', ' ']) {
            return Err(format!("invalid header access `res.headers{rest}`"));
        }
        return Ok(name.to_owned());
    }
    if let Some(inner) = rest.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        let name = parse_quoted_string(inner.trim())?;
        if name.is_empty() {
            return Err("header name cannot be empty".to_owned());
        }
        return Ok(name);
    }
    Err(format!("invalid header access `res.headers{rest}`"))
}

pub(crate) fn parse_path_segments(mut input: &str) -> Result<Vec<PathSegment>, String> {
    let mut segments = Vec::new();

    while !input.is_empty() {
        if let Some(rest) = input.strip_prefix('.') {
            if rest.is_empty() || rest.starts_with('.') {
                return Err(format!("unsupported path syntax near `{input}`"));
            }
            input = rest;
            let seg = take_field_ident(&mut input)?;
            segments.push(PathSegment::Field(seg));
        } else if input.starts_with('[') {
            let seg = take_bracket_segment(&mut input)?;
            segments.push(seg);
        } else if segments.is_empty() {
            let seg = take_field_ident(&mut input)?;
            segments.push(PathSegment::Field(seg));
        } else {
            return Err(format!("unexpected token in path near `{input}`"));
        }
    }

    if segments.is_empty() {
        return Err("path cannot be empty".to_owned());
    }
    Ok(segments)
}

fn take_field_ident(input: &mut &str) -> Result<String, String> {
    let end = input.find(['.', '[']).unwrap_or(input.len());
    let ident = &input[..end];
    if ident.is_empty() {
        return Err(format!("expected field name before `{input}`"));
    }
    if ident == "*" || ident.contains(['?', '@', '(', ')', ' ', '\t', '\n', ']', '"', '\'']) {
        return Err(format!("unsupported path segment `{ident}`"));
    }
    *input = &input[end..];
    Ok(ident.to_owned())
}

fn take_bracket_segment(input: &mut &str) -> Result<PathSegment, String> {
    let rest = input
        .strip_prefix('[')
        .ok_or_else(|| "expected `[`".to_owned())?;
    let trimmed = rest.trim_start();

    if trimmed.starts_with('\'') || trimmed.starts_with('"') {
        let quote = trimmed.as_bytes()[0] as char;
        let (key, after_quote) = parse_quoted_prefix(trimmed, quote)?;
        let after_ws = after_quote.trim_start();
        let Some(after_close) = after_ws.strip_prefix(']') else {
            return Err(format!("expected `]` after quoted key in `{input}`"));
        };
        *input = after_close;
        return Ok(PathSegment::Field(key));
    }

    let Some(close_idx) = rest.find(']') else {
        return Err(format!("unclosed `[` in `{input}`"));
    };
    let inside = rest[..close_idx].trim();
    if inside.is_empty() {
        return Err("empty `[]` subscript is not supported".to_owned());
    }
    let idx = inside
        .parse::<usize>()
        .map_err(|_| format!("unsupported array subscript `[{inside}]`"))?;
    *input = &rest[close_idx + 1..];
    Ok(PathSegment::Index(idx))
}

pub(crate) fn parse_quoted_string(input: &str) -> Result<String, String> {
    let trimmed = input.trim();
    let Some(first) = trimmed.chars().next() else {
        return Err("expected quoted string".to_owned());
    };
    if first != '\'' && first != '"' {
        return Err(format!("expected quoted string, got `{trimmed}`"));
    }
    let (value, rest) = parse_quoted_prefix(trimmed, first)?;
    if !rest.trim().is_empty() {
        return Err(format!("unexpected trailing characters `{rest}`"));
    }
    Ok(value)
}

pub(crate) fn parse_quoted_prefix(input: &str, quote: char) -> Result<(String, &str), String> {
    let mut chars = input.char_indices();
    let Some((_, first)) = chars.next() else {
        return Err("expected quoted string".to_owned());
    };
    if first != quote {
        return Err(format!("expected `{quote}`"));
    }
    let mut out = String::new();
    let mut escaped = false;
    for (idx, ch) in chars {
        if escaped {
            match ch {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '\\' => out.push('\\'),
                '\'' => out.push('\''),
                '"' => out.push('"'),
                other => {
                    out.push('\\');
                    out.push(other);
                }
            }
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == quote {
            return Ok((out, &input[idx + ch.len_utf8()..]));
        }
        out.push(ch);
    }
    Err(format!("unterminated `{quote}` string literal"))
}

/// Evaluates a compiled [`ResponseExpr`] against an [`HttpResponse`].
///
/// Accepts an optional pre-parsed JSON body so multiple actions/assertions on
/// the same response avoid reparsing the JSON payload.
pub(crate) fn evaluate_response_expr(
    expr: &ResponseExpr,
    response: &HttpResponse,
    parsed_body: Option<&Value>,
) -> Option<ExtractedValue> {
    match expr {
        ResponseExpr::Status => Some(ExtractedValue::Number(f64::from(response.status.as_u16()))),
        ResponseExpr::StatusText => Some(ExtractedValue::Text(
            response
                .status
                .canonical_reason()
                .unwrap_or_default()
                .to_owned(),
        )),
        ResponseExpr::ResponseTimeMs => Some(ExtractedValue::Number(
            response.timings.total.as_secs_f64() * 1000.0,
        )),
        ResponseExpr::Url => Some(ExtractedValue::Text(response.url.as_str().to_owned())),
        ResponseExpr::Header(name) => {
            let mut values = response
                .headers
                .get_all(name.as_str())
                .iter()
                .filter_map(|v| v.to_str().ok());
            let first = values.next()?;
            let mut combined = first.to_owned();
            for next in values {
                combined.push_str(", ");
                combined.push_str(next);
            }
            Some(ExtractedValue::Text(combined))
        }
        ResponseExpr::RawBody => Some(ExtractedValue::Text(
            String::from_utf8_lossy(&response.body).into_owned(),
        )),
        ResponseExpr::BodyPath(segments) => {
            if segments.is_empty() {
                return match parsed_body {
                    Some(v) => Some(ExtractedValue::Json(v.clone())),
                    None => Some(ExtractedValue::Text(
                        String::from_utf8_lossy(&response.body).into_owned(),
                    )),
                };
            }
            let root = parsed_body?;
            traverse_json(root, segments)
        }
    }
}

fn traverse_json(root: &Value, segments: &[PathSegment]) -> Option<ExtractedValue> {
    let mut current = root;
    for (idx, seg) in segments.iter().enumerate() {
        match seg {
            PathSegment::Field(name) => match current {
                Value::Object(map) => {
                    if let Some(next) = map.get(name) {
                        current = next;
                    } else if name == "length" && idx + 1 == segments.len() {
                        return Some(ExtractedValue::Number(map.len() as f64));
                    } else {
                        return None;
                    }
                }
                Value::Array(arr) if name == "length" && idx + 1 == segments.len() => {
                    return Some(ExtractedValue::Number(arr.len() as f64));
                }
                Value::String(s) if name == "length" && idx + 1 == segments.len() => {
                    return Some(ExtractedValue::Number(s.chars().count() as f64));
                }
                _ => return None,
            },
            PathSegment::Index(i) => match current {
                Value::Array(arr) => {
                    current = arr.get(*i)?;
                }
                _ => return None,
            },
        }
    }
    Some(ExtractedValue::Json(current.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_various_response_and_jsonq_expressions() {
        assert_eq!(
            parse_response_expr("res.status").unwrap(),
            ResponseExpr::Status
        );
        assert_eq!(
            parse_response_expr("res.headers['X-Request-Id']").unwrap(),
            ResponseExpr::Header("X-Request-Id".to_owned())
        );
        assert_eq!(
            parse_response_expr("res.getHeader(\"Location\")").unwrap(),
            ResponseExpr::Header("Location".to_owned())
        );
        assert_eq!(
            parse_response_expr("res.body.data.items[0].id").unwrap(),
            ResponseExpr::BodyPath(vec![
                PathSegment::Field("data".to_owned()),
                PathSegment::Field("items".to_owned()),
                PathSegment::Index(0),
                PathSegment::Field("id".to_owned()),
            ])
        );
        assert_eq!(
            parse_response_expr("$.user['first-name']").unwrap(),
            ResponseExpr::BodyPath(vec![
                PathSegment::Field("user".to_owned()),
                PathSegment::Field("first-name".to_owned()),
            ])
        );
        assert_eq!(
            parse_response_expr("res.getBody().token").unwrap(),
            ResponseExpr::BodyPath(vec![PathSegment::Field("token".to_owned())])
        );

        // Unsupported wildcards / recursive descent fail fast at parse time.
        assert!(parse_response_expr("$..token").is_err());
        assert!(parse_response_expr("$.items[*].id").is_err());
        assert!(parse_response_expr("res.unknownProp").is_err());
    }

    #[test]
    fn traverses_json_and_array_length() {
        let doc = json!({
            "token": "abc",
            "items": [{"id": 10}, {"id": 20}]
        });
        let segs = parse_path_segments("items[1].id").unwrap();
        assert_eq!(traverse_json(&doc, &segs).unwrap().to_var_string(), "20");
        let len_segs = parse_path_segments("items.length").unwrap();
        assert_eq!(traverse_json(&doc, &len_segs).unwrap().to_var_string(), "2");
    }
}
