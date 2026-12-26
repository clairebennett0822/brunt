//! Redacts sensitive headers, URL credentials/query params, body fields, and
//! known Bruno secret variable values from `brunt send` output by default.

pub const REDACTED: &str = "[REDACTED]";

const SECRET_WORDS: [&str; 14] = [
    "accesskey",
    "apikey",
    "authorization",
    "cookie",
    "credential",
    "jwt",
    "passphrase",
    "passwd",
    "password",
    "privatekey",
    "pwd",
    "secret",
    "signature",
    "token",
];

/// Configured redactor holding optional known secret values from `VarStore` / `ExecutionPlan`.
#[derive(Debug, Clone)]
pub struct Redactor {
    enabled: bool,
    /// Non-empty secret literals sorted longest-first so shorter substrings don't break longer secrets.
    literal_secrets: Vec<String>,
}

impl Redactor {
    pub fn new(enabled: bool, secrets: Vec<String>) -> Self {
        let mut literal_secrets: Vec<String> =
            secrets.into_iter().filter(|s| !s.is_empty()).collect();
        literal_secrets.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        literal_secrets.dedup();
        Self {
            enabled,
            literal_secrets,
        }
    }

    pub fn redact_header(&self, name: &str, value: &str) -> String {
        if !self.enabled {
            return value.to_owned();
        }
        if name.eq_ignore_ascii_case("access-control-allow-credentials") {
            return self.redact_literals(value);
        }
        if is_secret_name(name) || name.eq_ignore_ascii_case("x-auth") {
            return REDACTED.to_owned();
        }
        self.redact_literals(&redact_url(value))
    }

    pub fn redact_url(&self, text: &str) -> String {
        if !self.enabled {
            return text.to_owned();
        }
        self.redact_literals(&redact_url(text))
    }

    pub fn redact_body(&self, content_type: &str, body: &str) -> String {
        if !self.enabled {
            return body.to_owned();
        }
        self.redact_literals(&redact_body(content_type, body))
    }

    pub fn redact_var_value(&self, var_name: &str, value: &str, is_marked_secret: bool) -> String {
        if !self.enabled {
            return value.to_owned();
        }
        if is_marked_secret || is_secret_name(var_name) {
            return REDACTED.to_owned();
        }
        self.redact_literals(&redact_url(value))
    }

    pub fn redact_text(&self, text: &str) -> String {
        if !self.enabled {
            return text.to_owned();
        }
        self.redact_literals(&redact_url(text))
    }

    fn redact_literals(&self, text: &str) -> String {
        if self.literal_secrets.is_empty() {
            return text.to_owned();
        }
        let mut out = text.to_owned();
        for secret in &self.literal_secrets {
            if out.contains(secret.as_str()) {
                out = out.replace(secret.as_str(), REDACTED);
            }
        }
        out
    }
}

pub fn is_secret_name(name: &str) -> bool {
    let normalized: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    SECRET_WORDS.iter().any(|word| normalized.contains(word))
}

fn redact_url(text: &str) -> String {
    redact_pairs(&redact_userinfo(text), false)
}

fn redact_body(content_type: &str, body: &str) -> String {
    let content_type = content_type.to_ascii_lowercase();
    let is_json = body.trim_start().starts_with(['{', '[']);
    let looks_like_form = content_type.is_empty()
        && body.contains('=')
        && !body.contains(|c: char| c.is_whitespace() || c == '<');
    let is_form = content_type.starts_with("application/x-www-form-urlencoded");
    if !is_json && (is_form || looks_like_form) {
        return redact_pairs(&redact_userinfo(body), true);
    }
    let unsupported = content_type.starts_with("multipart/") || content_type.contains("xml");
    if unsupported && is_secret_name(body) {
        return format!("{REDACTED} (this {content_type} body may contain credentials)");
    }
    redact_url(&redact_json(body))
}

fn redact_userinfo(text: &str) -> String {
    let ends_authority =
        |c: char| c.is_whitespace() || matches!(c, '/' | '\\' | '?' | '#' | '"' | '\'' | '<' | '>');
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(colon) = rest.find(':') {
        let (before, after) = rest.split_at(colon + 1);
        out.push_str(before);
        rest = after;
        for slashes in ["//", r"\/\/"] {
            if let Some(authority) = after.strip_prefix(slashes) {
                out.push_str(slashes);
                rest = authority;
                let end = authority.find(ends_authority).unwrap_or(authority.len());
                if let Some(at) = authority[..end].rfind('@') {
                    out.push_str(REDACTED);
                    rest = &authority[at..];
                }
            }
        }
    }
    out.push_str(rest);
    out
}

fn redact_pairs(text: &str, form: bool) -> String {
    let ends_url = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>');
    let ends_name = |c: char| matches!(c, '=' | '&') || (!form && (c == '#' || ends_url(c)));
    let ends_value = |c: char| c == '&' || (!form && (c == '#' || ends_url(c)));

    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut at_name = form;
    loop {
        if at_name {
            let name = &rest[..rest.find(ends_name).unwrap_or(rest.len())];
            let secret = is_secret_name(name)
                || name.eq_ignore_ascii_case("key")
                || name.eq_ignore_ascii_case("sig");
            if let Some(value) = rest[name.len()..].strip_prefix('=').filter(|_| secret) {
                out.push_str(name);
                out.push('=');
                out.push_str(REDACTED);
                rest = &value[value.find(ends_value).unwrap_or(value.len())..];
            }
        }
        let Some(delimiter) = rest.find(['?', '&', '#']) else {
            out.push_str(rest);
            return out;
        };
        out.push_str(&rest[..=delimiter]);
        rest = &rest[delimiter + 1..];
        at_name = true;
    }
}

fn redact_json(text: &str) -> String {
    let bytes = text.as_bytes();
    let skip_space = |from: usize| {
        let space = bytes[from..].iter().take_while(|b| b.is_ascii_whitespace());
        from + space.count()
    };
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    while let Some(quote) = text[done..].find('"') {
        let start = done + quote;
        let end = string_end(bytes, start);
        let colon = skip_space(end);
        if bytes.get(colon) == Some(&b':') && is_secret_name(&text[start..end]) {
            let value = skip_space(colon + 1);
            let value_end = value_end(bytes, value);
            out.push_str(&text[done..value]);
            if matches!(&text[value..value_end], "" | "null") {
                out.push_str(&text[value..value_end]);
            } else {
                out.push('"');
                out.push_str(REDACTED);
                out.push('"');
            }
            done = value_end;
        } else {
            out.push_str(&text[done..end]);
            done = end;
        }
    }
    out.push_str(&text[done..]);
    out
}

fn string_end(json: &[u8], start: usize) -> usize {
    let mut at = start + 1;
    while at < json.len() {
        match json[at] {
            b'\\' => at += 2,
            b'"' => return at + 1,
            _ => at += 1,
        }
    }
    json.len()
}

fn value_end(json: &[u8], start: usize) -> usize {
    let mut depth = 0_usize;
    let mut at = start;
    while at < json.len() {
        match json[at] {
            b'"' => {
                at = string_end(json, at);
                if depth == 0 {
                    return at;
                }
                continue;
            }
            b'{' | b'[' => depth += 1,
            b'}' | b']' if depth == 0 => return at,
            b'}' | b']' => {
                depth -= 1;
                if depth == 0 {
                    return at + 1;
                }
            }
            b',' if depth == 0 => return at,
            byte if depth == 0 && byte.is_ascii_whitespace() => return at,
            _ => {}
        }
        at += 1;
    }
    json.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_headers_urls_bodies_and_custom_secret_literals() {
        let redactor = Redactor::new(true, vec!["my-custom-val".to_owned()]);
        assert_eq!(
            redactor.redact_header("Authorization", "Bearer abc"),
            REDACTED
        );
        assert_eq!(
            redactor.redact_header("X-Custom", "v=my-custom-val"),
            "v=[REDACTED]"
        );
        assert_eq!(
            redactor.redact_url("https://api.test/v1?api_key=k1&q=my-custom-val&page=2"),
            "https://api.test/v1?api_key=[REDACTED]&q=[REDACTED]&page=2"
        );
        assert_eq!(
            redactor.redact_body(
                "application/json",
                r#"{"user":"alice","password":"pw","note":"my-custom-val"}"#
            ),
            r#"{"user":"alice","password":"[REDACTED]","note":"[REDACTED]"}"#
        );

        let disabled = Redactor::new(false, vec!["my-custom-val".to_owned()]);
        assert_eq!(
            disabled.redact_header("Authorization", "Bearer abc"),
            "Bearer abc"
        );
    }
}
