use std::collections::BTreeMap;
use std::path::Path;

use brunt_collection::{ActionPhase, Script, ScriptPhase};

use crate::action::{ActionValueSource, CompiledAction};
use crate::error::{Diagnostic, DiagnosticKind};
use crate::jsonq::{ResponseExpr, parse_quoted_prefix, parse_quoted_string, parse_response_expr};

/// Translates a script block under the three-tier strategy:
/// - Empty or comment-only scripts lower to zero actions.
/// - Simple `bru.setVar("key", <expr>)` / `bru.setEnvVar("key", <expr>)` statements
///   (with optional single-assignment `const`/`let`/`var` aliases to `res.body` / `res.getBody()` / `res.headers`)
///   lower cleanly to Tier-1 [`CompiledAction`]s.
/// - Any other JavaScript fails fast with an explicit [`Diagnostic`] pointing to the exact file and line.
pub(crate) fn translate_script(
    script: &Script,
    fallback_file: Option<&Path>,
) -> Result<Vec<CompiledAction>, Vec<Diagnostic>> {
    let file = script.source_file.as_deref().or(fallback_file);
    let action_phase = match &script.phase {
        ScriptPhase::BeforeRequest => ActionPhase::BeforeRequest,
        ScriptPhase::AfterResponse | ScriptPhase::Tests => ActionPhase::AfterResponse,
        ScriptPhase::Other(other) => {
            return Err(vec![Diagnostic::error(
                DiagnosticKind::UnsupportedScript,
                file,
                script.line,
                format!("unsupported script phase `{other}`"),
            )]);
        }
    };

    let statements = match split_statements(&script.code) {
        Ok(stmts) => stmts,
        Err((offset, reason)) => {
            return Err(vec![Diagnostic::error(
                DiagnosticKind::UnsupportedScript,
                file,
                line_with_offset(script.line, offset),
                format!("unsupported script syntax: {reason}"),
            )]);
        }
    };

    let mut actions = Vec::new();
    let mut aliases: BTreeMap<String, String> = BTreeMap::new();
    let mut diagnostics = Vec::new();

    for stmt in statements {
        let stmt_line = line_with_offset(script.line, stmt.line_offset);

        if let Some((alias_name, target_expr)) = try_parse_alias(&stmt.text, &aliases) {
            if action_phase == ActionPhase::BeforeRequest {
                diagnostics.push(Diagnostic::error(
                    DiagnosticKind::UnsupportedScript,
                    file,
                    stmt_line,
                    "cannot reference response values in a `before-request` script",
                ));
                continue;
            }
            aliases.insert(alias_name, target_expr);
            continue;
        }

        match try_parse_set_var(&stmt.text, &action_phase, &aliases) {
            Ok(Some((var_name, source))) => {
                actions.push(CompiledAction {
                    phase: action_phase.clone(),
                    target_var: var_name,
                    scope: None,
                    source,
                    lowered_from_script: true,
                    source_file: file.map(Path::to_path_buf),
                    line: stmt_line,
                });
            }
            Ok(None) => {
                let preview = truncate_preview(&stmt.text, 60);
                let hint = if script.phase == ScriptPhase::Tests {
                    "replace JS test scripts with declarative `runtime.assertions`"
                } else {
                    "only simple `bru.setVar(\"key\", res.body.path)` patterns are statically supported; replace custom JS with declarative `runtime.actions`"
                };
                diagnostics.push(Diagnostic::error(
                    DiagnosticKind::UnsupportedScript,
                    file,
                    stmt_line,
                    format!("unsupported script statement `{preview}` ({hint})"),
                ));
            }
            Err(reason) => {
                diagnostics.push(Diagnostic::error(
                    DiagnosticKind::UnsupportedScript,
                    file,
                    stmt_line,
                    reason,
                ));
            }
        }
    }

    if diagnostics.is_empty() {
        Ok(actions)
    } else {
        Err(diagnostics)
    }
}

fn line_with_offset(base: Option<usize>, offset: usize) -> Option<usize> {
    base.map(|line| line + offset)
}

#[derive(Debug)]
struct Statement {
    text: String,
    line_offset: usize,
}

/// Splits JavaScript source into top-level statements while respecting single/double
/// quoted strings, parentheses/brackets/braces, `//` line comments, and `/* ... */`
/// block comments.
fn split_statements(code: &str) -> Result<Vec<Statement>, (usize, String)> {
    let mut statements = Vec::new();
    let mut current = String::new();
    let mut stmt_start_line: Option<usize> = None;
    let mut line_offset = 0usize;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut brace_depth = 0usize;

    let bytes = code.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];

        // Line comment `// ...`
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }

        // Block comment `/* ... */`
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let start_line = line_offset;
            i += 2;
            let mut closed = false;
            while i + 1 < bytes.len() {
                if bytes[i] == b'\n' {
                    line_offset += 1;
                }
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err((start_line, "unterminated block comment".to_owned()));
            }
            continue;
        }

        // Quoted string literal (`'...'` or `"..."`)
        if b == b'\'' || b == b'"' {
            if stmt_start_line.is_none() {
                stmt_start_line = Some(line_offset);
            }
            consume_quoted_string(code, &mut i, &mut current, &mut line_offset, b)?;
            continue;
        }

        // JS backtick template literal (`` `...` ``, including `${...}` interpolations)
        if b == b'`' {
            if stmt_start_line.is_none() {
                stmt_start_line = Some(line_offset);
            }
            consume_template_literal(code, &mut i, &mut current, &mut line_offset)?;
            continue;
        }

        if b == b'\n' {
            if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 {
                flush_statement(&mut current, &mut stmt_start_line, &mut statements);
            } else {
                current.push('\n');
            }
            line_offset += 1;
            i += 1;
            continue;
        }

        if b == b';' && paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 {
            flush_statement(&mut current, &mut stmt_start_line, &mut statements);
            i += 1;
            continue;
        }

        let ch = code[i..].chars().next().unwrap();
        i += ch.len_utf8();

        if !ch.is_whitespace() && stmt_start_line.is_none() {
            stmt_start_line = Some(line_offset);
        }

        match ch {
            '(' => paren_depth += 1,
            ')' => {
                if paren_depth == 0 {
                    return Err((line_offset, "unmatched `)`".to_owned()));
                }
                paren_depth -= 1;
            }
            '[' => bracket_depth += 1,
            ']' => {
                if bracket_depth == 0 {
                    return Err((line_offset, "unmatched `]`".to_owned()));
                }
                bracket_depth -= 1;
            }
            '{' => brace_depth += 1,
            '}' => {
                if brace_depth == 0 {
                    return Err((line_offset, "unmatched `}`".to_owned()));
                }
                brace_depth -= 1;
            }
            _ => {}
        }
        current.push(ch);
    }

    if paren_depth != 0 || bracket_depth != 0 || brace_depth != 0 {
        return Err((
            stmt_start_line.unwrap_or(line_offset),
            "unclosed delimiter in script".to_owned(),
        ));
    }

    flush_statement(&mut current, &mut stmt_start_line, &mut statements);
    Ok(statements)
}

fn consume_quoted_string(
    code: &str,
    i: &mut usize,
    current: &mut String,
    line_offset: &mut usize,
    quote: u8,
) -> Result<(), (usize, String)> {
    let bytes = code.as_bytes();
    let start_line = *line_offset;
    current.push(quote as char);
    *i += 1;
    let mut escaped = false;
    while *i < bytes.len() {
        let ch = code[*i..].chars().next().unwrap();
        current.push(ch);
        *i += ch.len_utf8();
        if ch == '\n' {
            *line_offset += 1;
        }
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch as u32 == u32::from(quote) {
            return Ok(());
        }
    }
    Err((start_line, "unterminated string literal".to_owned()))
}

fn consume_template_literal(
    code: &str,
    i: &mut usize,
    current: &mut String,
    line_offset: &mut usize,
) -> Result<(), (usize, String)> {
    let bytes = code.as_bytes();
    let start_line = *line_offset;
    current.push('`');
    *i += 1;

    while *i < bytes.len() {
        let b = bytes[*i];
        if b == b'\\' {
            current.push('\\');
            *i += 1;
            if *i < bytes.len() {
                let ch = code[*i..].chars().next().unwrap();
                current.push(ch);
                *i += ch.len_utf8();
                if ch == '\n' {
                    *line_offset += 1;
                }
            }
            continue;
        }
        if b == b'`' {
            current.push('`');
            *i += 1;
            return Ok(());
        }
        if b == b'$' && *i + 1 < bytes.len() && bytes[*i + 1] == b'{' {
            current.push_str("${");
            *i += 2;
            let mut depth = 1usize;
            while *i < bytes.len() && depth > 0 {
                let ib = bytes[*i];
                if ib == b'\'' || ib == b'"' {
                    consume_quoted_string(code, i, current, line_offset, ib)?;
                    continue;
                }
                if ib == b'`' {
                    consume_template_literal(code, i, current, line_offset)?;
                    continue;
                }
                if ib == b'/' && *i + 1 < bytes.len() && bytes[*i + 1] == b'/' {
                    *i += 2;
                    while *i < bytes.len() && bytes[*i] != b'\n' {
                        *i += 1;
                    }
                    continue;
                }
                if ib == b'/' && *i + 1 < bytes.len() && bytes[*i + 1] == b'*' {
                    let comment_start = *line_offset;
                    *i += 2;
                    let mut closed = false;
                    while *i + 1 < bytes.len() {
                        if bytes[*i] == b'\n' {
                            *line_offset += 1;
                        }
                        if bytes[*i] == b'*' && bytes[*i + 1] == b'/' {
                            *i += 2;
                            closed = true;
                            break;
                        }
                        *i += 1;
                    }
                    if !closed {
                        return Err((comment_start, "unterminated block comment".to_owned()));
                    }
                    continue;
                }
                let ch = code[*i..].chars().next().unwrap();
                current.push(ch);
                *i += ch.len_utf8();
                if ch == '\n' {
                    *line_offset += 1;
                } else if ch == '{' {
                    depth += 1;
                } else if ch == '}' {
                    depth -= 1;
                }
            }
            if depth != 0 {
                return Err((
                    start_line,
                    "unterminated template literal interpolation".to_owned(),
                ));
            }
            continue;
        }
        let ch = code[*i..].chars().next().unwrap();
        current.push(ch);
        *i += ch.len_utf8();
        if ch == '\n' {
            *line_offset += 1;
        }
    }

    Err((start_line, "unterminated template literal".to_owned()))
}

fn flush_statement(current: &mut String, start_line: &mut Option<usize>, out: &mut Vec<Statement>) {
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        out.push(Statement {
            text: trimmed.to_owned(),
            line_offset: start_line.unwrap_or(0),
        });
    }
    current.clear();
    *start_line = None;
}

/// Recognizes single-assignment local aliases such as `const body = res.getBody()`
/// or `const data = res.body.data`.
fn try_parse_alias(stmt: &str, aliases: &BTreeMap<String, String>) -> Option<(String, String)> {
    let rest = stmt
        .strip_prefix("const ")
        .or_else(|| stmt.strip_prefix("let "))
        .or_else(|| stmt.strip_prefix("var "))?
        .trim();
    let (lhs, rhs) = rest.split_once('=')?;
    let ident = lhs.trim();
    if !is_js_ident(ident) {
        return None;
    }
    let rhs = expand_alias(rhs.trim(), aliases);
    if !rhs.starts_with("res.") {
        return None;
    }
    // Validate that the RHS is a clean response expression (or `res.headers`).
    if rhs == "res.headers" {
        return Some((ident.to_owned(), rhs));
    }
    parse_response_expr(&rhs).ok()?;
    Some((ident.to_owned(), rhs))
}

fn try_parse_set_var(
    stmt: &str,
    phase: &ActionPhase,
    aliases: &BTreeMap<String, String>,
) -> Result<Option<(String, ActionValueSource)>, String> {
    let rest = if let Some(r) = stmt.strip_prefix("bru.setVar") {
        r
    } else if let Some(r) = stmt.strip_prefix("bru.setEnvVar") {
        r
    } else {
        return Ok(None);
    };

    let rest = rest.trim();
    let Some(args) = rest.strip_prefix('(').and_then(|s| s.strip_suffix(')')) else {
        return Ok(None);
    };
    let args = args.trim();
    let Some(quote) = args.chars().next().filter(|&c| c == '\'' || c == '"') else {
        return Err(
            "dynamic variable name in `bru.setVar(...)` is not statically supported".to_owned(),
        );
    };
    let (var_name, after_name) = parse_quoted_prefix(args, quote)
        .map_err(|reason| format!("invalid variable name in `bru.setVar(...)`: {reason}"))?;
    if var_name.trim().is_empty() {
        return Err("variable name in `bru.setVar(...)` cannot be empty".to_owned());
    }
    let Some(value_raw) = after_name.trim_start().strip_prefix(',') else {
        return Err("expected two arguments in `bru.setVar(name, value)`".to_owned());
    };
    let value_expr = value_raw.trim();
    if value_expr.is_empty() {
        return Err("missing value argument in `bru.setVar(...)`".to_owned());
    }

    // 1. Static literal (`"foo"`, `'bar'`, `true`, `false`, `123`) — stored verbatim, never expanded as a Bruno template.
    if let Some(lit) = try_parse_static_literal(value_expr)? {
        return Ok(Some((var_name, ActionValueSource::Literal(lit))));
    }

    // 2. Response expression (`res.body.token`, `res.getBody().id`, `res.headers['x-token']`, alias).
    let expanded = expand_alias(value_expr, aliases);
    if !expanded.starts_with("res.") {
        return Err(format!(
            "unsupported value expression `{value_expr}` in `bru.setVar(\"{var_name}\", ...)` (expected `res.body.<path>`, `res.headers[...]`, `res.status`, or a literal)"
        ));
    }
    if *phase == ActionPhase::BeforeRequest {
        return Err(format!(
            "cannot read `{value_expr}` in a `before-request` `bru.setVar` script"
        ));
    }
    let expr: ResponseExpr = parse_response_expr(&expanded).map_err(|reason| {
        format!(
            "unsupported response expression `{value_expr}` in `bru.setVar(\"{var_name}\", ...)`: {reason}"
        )
    })?;
    Ok(Some((var_name, ActionValueSource::Response(expr))))
}

fn try_parse_static_literal(expr: &str) -> Result<Option<String>, String> {
    if expr.starts_with('\'') || expr.starts_with('"') {
        let s = parse_quoted_string(expr)?;
        return Ok(Some(s));
    }
    if expr == "true" || expr == "false" {
        return Ok(Some(expr.to_owned()));
    }
    if let Ok(n) = expr.parse::<f64>() {
        if n.is_finite() {
            return Ok(Some(expr.to_owned()));
        }
    }
    Ok(None)
}

fn expand_alias(expr: &str, aliases: &BTreeMap<String, String>) -> String {
    let ident_end = expr
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '$')
        .unwrap_or(expr.len());
    let head = &expr[..ident_end];
    let tail = &expr[ident_end..];
    if let Some(target) = aliases.get(head) {
        if tail.is_empty() || tail.starts_with('.') || tail.starts_with('[') {
            return format!("{target}{tail}");
        }
    }
    expr.to_owned()
}

fn is_js_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() && first != '_' && first != '$' {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

fn truncate_preview(s: &str, max_chars: usize) -> String {
    let single_line: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.chars().count() <= max_chars {
        single_line
    } else {
        let mut out: String = single_line.chars().take(max_chars).collect();
        out.push_str("...");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jsonq::PathSegment;

    fn script(phase: ScriptPhase, code: &str, line: usize) -> Script {
        Script {
            phase,
            code: code.to_owned(),
            source_file: Some("test.yml".into()),
            line: Some(line),
        }
    }

    #[test]
    fn lowers_simple_bru_set_var_and_alias_patterns() {
        let s = script(
            ScriptPhase::AfterResponse,
            r#"
// extract credentials from login payload
const body = res.getBody();
bru.setVar("token", body.data.token);
bru.setEnvVar('sessionId', res.headers['x-session-id']);
bru.setVar("url", "https://example.com/a;b");
"#,
            20,
        );
        let actions = translate_script(&s, None).unwrap();
        assert_eq!(actions.len(), 3);
        assert!(actions.iter().all(|a| a.lowered_from_script));
        assert_eq!(actions[0].target_var, "token");
        assert_eq!(
            actions[0].source,
            ActionValueSource::Response(ResponseExpr::BodyPath(vec![
                PathSegment::Field("data".to_owned()),
                PathSegment::Field("token".to_owned()),
            ]))
        );
        assert_eq!(actions[1].target_var, "sessionId");
        assert_eq!(
            actions[1].source,
            ActionValueSource::Response(ResponseExpr::Header("x-session-id".to_owned()))
        );
        assert_eq!(actions[2].target_var, "url");
        assert_eq!(
            actions[2].source,
            ActionValueSource::Literal("https://example.com/a;b".to_owned())
        );
    }

    #[test]
    fn treats_js_template_literals_with_apostrophes_as_unsupported_statements() {
        let s = script(
            ScriptPhase::AfterResponse,
            "bru.setVar(\"ok\", res.body.id);\nconst msg = `user's id: ${res.body.id}`;",
            40,
        );
        let diags = translate_script(&s, None).unwrap_err();
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].kind, DiagnosticKind::UnsupportedScript);
        assert_eq!(diags[0].line, Some(41));
        assert!(
            diags[0].message.contains("unsupported script statement"),
            "unexpected message: {}",
            diags[0].message
        );
    }

    #[test]
    fn fails_fast_with_exact_line_on_unsupported_js() {
        let s = script(
            ScriptPhase::AfterResponse,
            "bru.setVar(\"ok\", res.body.id);\nconsole.log(res.body);",
            30,
        );
        let diags = translate_script(&s, None).unwrap_err();
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].kind, DiagnosticKind::UnsupportedScript);
        assert_eq!(diags[0].file, "test.yml");
        assert_eq!(diags[0].line, Some(31));
    }

    #[test]
    fn rejects_response_access_in_before_request_script() {
        let s = script(
            ScriptPhase::BeforeRequest,
            "bru.setVar(\"tok\", res.body.token);",
            12,
        );
        let diags = translate_script(&s, None).unwrap_err();
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].line, Some(12));
    }
}
