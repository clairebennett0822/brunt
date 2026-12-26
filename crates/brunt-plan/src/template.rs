use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::dynamic::resolve_dynamic_var;
use crate::error::PlanError;
use crate::vars::VarStore;

const MAX_EXPANSION_DEPTH: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TemplatePart {
    Literal(String),
    Variable(String),
}

/// Parses a string containing `{{variable}}` placeholders into literal and
/// variable segments.
///
/// Unclosed `{{` sequences and multiline/nested braces are preserved verbatim so
/// JSON bodies such as `{"a":{"b":"{{val}}"}}` never produce false placeholders.
pub(crate) fn parse_template(input: &str) -> Vec<TemplatePart> {
    let mut parts = Vec::new();
    let mut literal = String::new();
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'{' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
            // For `{{{var}}}`, emit the outermost `{` literally so `{{var}}` parses cleanly.
            if i + 2 < bytes.len() && bytes[i + 2] == b'{' {
                literal.push('{');
                i += 1;
                continue;
            }
            if let Some(rel_end) = input[i + 2..].find("}}") {
                let inner = &input[i + 2..i + 2 + rel_end];
                let trimmed = inner.trim();
                if is_valid_var_name(trimmed) {
                    if !literal.is_empty() {
                        parts.push(TemplatePart::Literal(std::mem::take(&mut literal)));
                    }
                    parts.push(TemplatePart::Variable(trimmed.to_owned()));
                    i = i + 2 + rel_end + 2;
                    continue;
                }
            }
            literal.push_str("{{");
            i += 2;
            continue;
        }

        let ch = input[i..].chars().next().unwrap();
        literal.push(ch);
        i += ch.len_utf8();
    }

    if !literal.is_empty() {
        parts.push(TemplatePart::Literal(literal));
    }

    parts
}

fn is_valid_var_name(name: &str) -> bool {
    !name.is_empty()
        && !name
            .bytes()
            .any(|b| matches!(b, b'{' | b'}' | b'\n' | b'\r' | b'\0'))
}

/// Collects all unique `{{variable}}` names referenced directly by `input` in order of appearance.
pub(crate) fn extract_placeholders(input: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for part in parse_template(input) {
        if let TemplatePart::Variable(name) = part {
            if seen.insert(name.clone()) {
                out.push(name);
            }
        }
    }
    out
}

/// Renders all `{{variable}}` placeholders in `input` recursively against `vars`.
pub(crate) fn render_template(input: &str, vars: &VarStore) -> Result<String, PlanError> {
    let mut stack = Vec::new();
    render_with_stack(input, vars, &mut stack, false)
}

/// Renders all statically available `{{variable}}` placeholders in `input` recursively,
/// leaving unresolved placeholders verbatim as `{{name}}`.
pub(crate) fn render_template_partial(input: &str, vars: &VarStore) -> Result<String, PlanError> {
    let mut stack = Vec::new();
    render_with_stack(input, vars, &mut stack, true)
}

fn render_with_stack(
    input: &str,
    vars: &VarStore,
    stack: &mut Vec<String>,
    allow_unresolved: bool,
) -> Result<String, PlanError> {
    if !input.contains("{{") {
        return Ok(input.to_owned());
    }
    let parts = parse_template(input);
    let mut out = String::with_capacity(input.len());
    for part in parts {
        match part {
            TemplatePart::Literal(text) => out.push_str(&text),
            TemplatePart::Variable(name) => {
                if stack.len() >= MAX_EXPANSION_DEPTH || stack.iter().any(|s| s == &name) {
                    return Err(PlanError::VariableCycle { name });
                }
                let Some(raw) = vars.get(&name) else {
                    if allow_unresolved {
                        out.push_str("{{");
                        out.push_str(&name);
                        out.push_str("}}");
                        continue;
                    }
                    if let Some(generated) = resolve_dynamic_var(&name) {
                        out.push_str(&generated);
                        continue;
                    }
                    return Err(PlanError::MissingVariable { name });
                };
                if raw.contains("{{") {
                    stack.push(name);
                    let expanded = render_with_stack(&raw, vars, stack, allow_unresolved)?;
                    stack.pop();
                    out.push_str(&expanded);
                } else {
                    out.push_str(&raw);
                }
            }
        }
    }
    Ok(out)
}

/// Best-effort lookup of the 1-based line number where `{{var_name}}` appears in `source_path`.
pub(crate) fn find_placeholder_line(source_path: Option<&Path>, var_name: &str) -> Option<usize> {
    let path = source_path?;
    let content = fs::read_to_string(path).ok()?;
    for (idx, line) in content.lines().enumerate() {
        if extract_placeholders(line).iter().any(|v| v == var_name) {
            return Some(idx + 1);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_and_nested_braces_without_false_placeholders() {
        let body = r#"{"user":{"name":"{{user}}","tags":["a"]},"nested":{"ok":true}}"#;
        assert_eq!(extract_placeholders(body), vec!["user"]);

        let triple = "{{{token}}}";
        let parts = parse_template(triple);
        assert_eq!(
            parts,
            vec![
                TemplatePart::Literal("{".to_owned()),
                TemplatePart::Variable("token".to_owned()),
                TemplatePart::Literal("}".to_owned()),
            ]
        );
    }

    #[test]
    fn resolves_chained_variables_and_detects_cycles() {
        let mut vars = VarStore::new();
        vars.set("host", "api.example.com");
        vars.set("baseUrl", "https://{{ host }}/v1");
        assert_eq!(
            render_template("{{baseUrl}}/orders", &vars).unwrap(),
            "https://api.example.com/v1/orders"
        );

        vars.set("a", "{{b}}");
        vars.set("b", "{{a}}");
        assert!(matches!(
            render_template("{{a}}", &vars).unwrap_err(),
            PlanError::VariableCycle { .. }
        ));
    }
}
