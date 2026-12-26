//! Removes credentials from text, recognizing them by the name they go under.
//!
//! Works on raw text rather than parsed documents so that truncated bodies are
//! covered too and everything else stays exactly as it was sent.

const REDACTED: &str = "[REDACTED]";

/// Matched anywhere in a lowercase name without punctuation, so that `token`
/// also covers `access_token` and `X-CSRF-Token`.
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

fn is_secret(name: &str) -> bool {
    let name: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    SECRET_WORDS.iter().any(|word| name.contains(word))
}

pub(crate) fn redact_header(name: &str, value: &str) -> String {
    if is_secret(name) || name.eq_ignore_ascii_case("x-auth") {
        REDACTED.into()
    } else {
        // Location and Referer hold URLs.
        redact_url(value)
    }
}

/// Redacts credentials, query, and fragment parameters of any URLs in `text`.
pub(crate) fn redact_url(text: &str) -> String {
    redact_pairs(&redact_userinfo(text), false)
}

pub(crate) fn redact_body(content_type: &str, body: &str) -> String {
    let content_type = content_type.to_ascii_lowercase();
    // `curl -d` labels JSON as a form unless told otherwise.
    let is_json = body.trim_start().starts_with(['{', '[']);
    let looks_like_form = content_type.is_empty()
        && body.contains('=')
        && !body.contains(|c: char| c.is_whitespace() || c == '<');
    let is_form = content_type.starts_with("application/x-www-form-urlencoded");
    if !is_json && (is_form || looks_like_form) {
        return redact_pairs(&redact_userinfo(body), true);
    }
    let unsupported = content_type.starts_with("multipart/") || content_type.contains("xml");
    if unsupported && is_secret(body) {
        return format!("{REDACTED} (this {content_type} body may contain credentials)");
    }
    // Text such as server-sent events can contain JSON too.
    redact_url(&redact_json(body))
}

/// Redacts everything between `://` and `@`, because the user name alone can
/// be an access token. Also handles slashes escaped as in JSON (`:\/\/`).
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

/// Redacts values of `name=value` pairs. In a form the whole text consists of
/// pairs, otherwise they start after `?`, `&`, or `#` and end with the URL.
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
            let secret = is_secret(name)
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

/// Redacts the whole value, including objects and arrays, of secret members.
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
        if bytes.get(colon) == Some(&b':') && is_secret(&text[start..end]) {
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

/// Index after the string starting at `start`, or the end of a truncated one.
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

/// Index after the value starting at `start`, or the end of a truncated one.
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
    fn headers() {
        for name in [
            "Authorization",
            "proxy-authorization",
            "Cookie",
            "Set-Cookie",
            "X-Api-Key",
            "X-CSRF-Token",
        ] {
            assert_eq!(redact_header(name, "s3cret"), REDACTED, "{name}");
        }
        assert_eq!(redact_header("Accept", "*/*"), "*/*");
        assert_eq!(
            redact_header(
                "Location",
                "https://app.test/cb#access_token=s3cret&state=1"
            ),
            "https://app.test/cb#access_token=[REDACTED]&state=1"
        );
    }

    #[test]
    fn urls() {
        for (url, expected) in [
            ("/users?page=2&sort=asc", "/users?page=2&sort=asc"),
            ("/a?key=s3cret", "/a?key=[REDACTED]"),
            (
                "/a?KEY=s3cret&Sig=s3cret",
                "/a?KEY=[REDACTED]&Sig=[REDACTED]",
            ),
            ("/a?token&b=1", "/a?token&b=1"),
            (
                "/a?next=/b?token=s3cret&c=1",
                "/a?next=/b?token=[REDACTED]&c=1",
            ),
            (
                "invalid redirect to \"/a?token=s3cret\": bad port",
                "invalid redirect to \"/a?token=[REDACTED]\": bad port",
            ),
        ] {
            assert_eq!(redact_url(url), expected);
        }
    }

    #[test]
    fn url_credentials() {
        for (text, expected) in [
            (
                "https://alice:s3cret@api.test:8443/login",
                "https://[REDACTED]@api.test:8443/login",
            ),
            ("https://s3cret@api.test", "https://[REDACTED]@api.test"),
            (
                "https://a:s3@cret@api.test/",
                "https://[REDACTED]@api.test/",
            ),
            (
                "GET http://a:s3cret@x.test failed, then http://b:s3cret@y.test",
                "GET http://[REDACTED]@x.test failed, then http://[REDACTED]@y.test",
            ),
            (
                "/a?next=https://a:s3cret@x.test/&token=s3cret",
                "/a?next=https://[REDACTED]@x.test/&token=[REDACTED]",
            ),
            // No credentials: ports, and `@` outside the authority.
            ("http://api.test:80/@ann", "http://api.test:80/@ann"),
            (
                "http://api.test?email=ann@x.test",
                "http://api.test?email=ann@x.test",
            ),
            ("mailto:ann@x.test", "mailto:ann@x.test"),
        ] {
            assert_eq!(redact_url(text), expected);
        }
        assert_eq!(
            redact_header("Location", "https://a:s3cret@api.test/"),
            "https://[REDACTED]@api.test/"
        );
        for (content_type, body) in [
            ("application/json", r#"{"next":"https://a:s3cret@x.test/"}"#),
            (
                "application/json",
                r#"{"next":"https:\/\/a:s3cret@x.test\/"}"#,
            ),
            (
                "application/x-www-form-urlencoded",
                "next=https://a:s3cret@x.test/",
            ),
            ("text/plain", "see https://a:s3cret@x.test/"),
        ] {
            let redacted = redact_body(content_type, body);
            assert_eq!(redacted, body.replace("a:s3cret", REDACTED));
        }
    }

    #[test]
    fn json_bodies() {
        for (body, expected) in [
            (
                r#"{"user": "ann", "password" : "a\"b,}", "n": 1}"#,
                r#"{"user": "ann", "password" : "[REDACTED]", "n": 1}"#,
            ),
            (
                r#"[{"refreshToken":{"v":["s3cret","}"]},"id":7}]"#,
                r#"[{"refreshToken":"[REDACTED]","id":7}]"#,
            ),
            (
                r#"{"token":12345,"secret":null,"a":"token"}"#,
                r#"{"token":"[REDACTED]","secret":null,"a":"token"}"#,
            ),
            (
                r#"{"next":"/a?token=s3cret","名":"值"}"#,
                r#"{"next":"/a?token=[REDACTED]","名":"值"}"#,
            ),
            // Cut off in the middle of a secret.
            (r#"{"password":"s3cr"#, r#"{"password":"[REDACTED]""#),
            (r#"{"token":{"value":"s3cr"#, r#"{"token":"[REDACTED]""#),
            (r#"{"password":"#, r#"{"password":"#),
            (r#"{"pass\"#, r#"{"pass\"#),
        ] {
            assert_eq!(redact_body("", body), expected);
        }
    }

    #[test]
    fn json_cut_off_anywhere() {
        let body = r#"{"é":[{"api_key" : {"v":"s3cret","w":["s3cret"]}}],"pwd":"\\\"s3cret"}"#;
        for (end, _) in body.char_indices() {
            let redacted = redact_body("application/json", &body[..end]);
            assert!(!redacted.contains("s3"), "{redacted}");
        }
    }

    #[test]
    fn form_bodies() {
        let form = "application/x-www-form-urlencoded; charset=utf-8";
        let body = "user=ann&password=a b#c&remember=1";
        let expected = "user=ann&password=[REDACTED]&remember=1";
        assert_eq!(redact_body(form, body), expected);
        assert_eq!(redact_body("", "password=x"), "password=[REDACTED]");
        assert_eq!(
            redact_body(form, r#"{"password":"a=b"}"#),
            r#"{"password":"[REDACTED]"}"#
        );
    }

    #[test]
    fn other_bodies() {
        let multipart = "multipart/form-data; boundary=x";
        let secret = "--x\r\nContent-Disposition: form-data; name=\"password\"\r\n\r\ns3cret";
        assert!(!redact_body(multipart, secret).contains("s3cret"));
        let xml = "<login><password>s3cret</password></login>";
        assert!(!redact_body("application/xml", xml).contains("s3cret"));

        assert_eq!(
            redact_body("text/event-stream", "data: {\"token\":\"s3cret\"}"),
            "data: {\"token\":\"[REDACTED]\"}"
        );

        for (content_type, body) in [
            ("application/xml", "<error>not found</error>"),
            ("text/plain", "Invalid token"),
            ("text/html", "<h1>Wrong password</h1>"),
            ("", ""),
        ] {
            assert_eq!(redact_body(content_type, body), body);
        }
    }
}
