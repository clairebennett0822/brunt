use std::str::FromStr;

use crate::{
    AuthConfig, CollectionError, HttpMethod, KeyValue, MultipartField, MultipartValue, Param,
    ParamKind, ParseWarning, ParsedCurl, RequestBody, RequestSettings, RequestSpec, ResolvedAuth,
};

/// Parses a `curl` command string into a canonical [`RequestSpec`] and any non-fatal warnings.
///
/// Supports multi-line `\` continuations, single/double/ANSI-C (`$'...'`) quoting,
/// headers, query/body flags (`-d`, `--data-raw`, `--data-binary`, `--data-urlencode`,
/// `--json`, `-F`), basic auth (`-u`), cookies (`-b`), redirect/timeout flags, and
/// Chrome/Safari/Postman "Copy as cURL" output.
pub fn parse_curl(input: &str) -> Result<ParsedCurl, CollectionError> {
    let tokens = tokenize_shell(input)?;
    if tokens.is_empty() {
        return Err(CollectionError::InvalidCurl("command is empty".to_owned()));
    }

    let mut idx = 0;
    if is_curl_binary(&tokens[0]) {
        idx = 1;
    }

    let mut method: Option<HttpMethod> = None;
    let mut force_get = false;
    let mut url: Option<String> = None;
    let mut headers: Vec<KeyValue> = Vec::new();
    let mut params: Vec<Param> = Vec::new();
    let mut auth = AuthConfig::None;
    let mut settings = RequestSettings::default();
    let mut warnings: Vec<ParseWarning> = Vec::new();

    let mut raw_data: Vec<String> = Vec::new();
    let mut json_data: Option<String> = None;
    let mut form_fields: Vec<MultipartField> = Vec::new();
    let mut end_of_options = false;

    while idx < tokens.len() {
        let token = &tokens[idx];
        idx += 1;

        if !end_of_options && token == "--" {
            end_of_options = true;
            continue;
        }

        if end_of_options || !token.starts_with('-') || token == "-" {
            if url.is_none() {
                url = Some(token.clone());
            } else {
                warnings.push(ParseWarning::general(
                    None,
                    None,
                    format!("ignoring extra positional argument `{token}`"),
                ));
            }
            continue;
        }

        if token.starts_with("--") {
            let (flag, inline_value) = match token.split_once('=') {
                Some((flag, value)) => (flag, Some(value.to_owned())),
                None => (token.as_str(), None),
            };
            let take_value = |idx: &mut usize,
                              inline: Option<String>,
                              flag: &str|
             -> Result<String, CollectionError> {
                if let Some(value) = inline {
                    return Ok(value);
                }
                if *idx < tokens.len() {
                    let value = tokens[*idx].clone();
                    *idx += 1;
                    Ok(value)
                } else {
                    Err(CollectionError::InvalidCurl(format!(
                        "flag `{flag}` requires a value"
                    )))
                }
            };

            match flag {
                "--request" => {
                    let value = take_value(&mut idx, inline_value, flag)?;
                    method = Some(parse_method(&value)?);
                }
                "--url" => {
                    url = Some(take_value(&mut idx, inline_value, flag)?);
                }
                "--header" => {
                    let value = take_value(&mut idx, inline_value, flag)?;
                    push_header(&value, &mut headers, &mut warnings);
                }
                "--data" | "--data-raw" | "--data-binary" | "--data-ascii" => {
                    let value = take_value(&mut idx, inline_value, flag)?;
                    if flag != "--data-raw" && value.starts_with('@') {
                        warnings.push(ParseWarning::general(
                            None,
                            None,
                            format!(
                                "file-backed curl payload `{value}` is stored literally; file loading is not performed during curl parsing"
                            ),
                        ));
                    }
                    raw_data.push(value);
                }
                "--data-urlencode" => {
                    let value = take_value(&mut idx, inline_value, flag)?;
                    raw_data.push(value);
                }
                "--json" => {
                    let value = take_value(&mut idx, inline_value, flag)?;
                    json_data = Some(value);
                }
                "--form" | "--form-string" => {
                    let value = take_value(&mut idx, inline_value, flag)?;
                    form_fields.push(parse_form_field(&value, flag == "--form-string")?);
                }
                "--get" => {
                    force_get = true;
                }
                "--head" => {
                    method = Some(HttpMethod::Head);
                }
                "--user" => {
                    let value = take_value(&mut idx, inline_value, flag)?;
                    auth = parse_basic_auth(&value);
                }
                "--user-agent" => {
                    let value = take_value(&mut idx, inline_value, flag)?;
                    headers.push(KeyValue::new("User-Agent", value));
                }
                "--referer" => {
                    let value = take_value(&mut idx, inline_value, flag)?;
                    headers.push(KeyValue::new("Referer", value));
                }
                "--cookie" => {
                    let value = take_value(&mut idx, inline_value, flag)?;
                    headers.push(KeyValue::new("Cookie", value));
                }
                "--location" => {
                    settings.follow_redirects = Some(true);
                }
                "--max-redirs" => {
                    let value = take_value(&mut idx, inline_value, flag)?;
                    let max: usize = value.parse().map_err(|_| {
                        CollectionError::InvalidCurl(format!(
                            "invalid `--max-redirs` value `{value}`"
                        ))
                    })?;
                    settings.max_redirects = Some(max);
                }
                "--max-time" => {
                    let value = take_value(&mut idx, inline_value, flag)?;
                    settings.timeout_ms = Some(parse_seconds_to_ms(&value, flag)?);
                }
                "--compressed" | "--silent" | "--show-error" | "--include" | "--verbose"
                | "--globoff" | "--no-buffer" | "--fail" | "--http1.1" | "--http2" => {}
                "--insecure" => {
                    warnings.push(ParseWarning::general(
                        None,
                        None,
                        "curl flag `--insecure` is not applied; TLS certificate verification remains enabled",
                    ));
                }
                "--proxy" | "--cacert" | "--cert" | "--key" | "--connect-timeout" | "--output"
                | "--resolve" | "--interface" => {
                    let _ = take_value(&mut idx, inline_value, flag)?;
                    warnings.push(ParseWarning::general(
                        None,
                        None,
                        format!("curl flag `{flag}` is not applied"),
                    ));
                }
                "--remote-name" => {
                    warnings.push(ParseWarning::general(
                        None,
                        None,
                        format!("curl flag `{flag}` is not applied"),
                    ));
                }
                other => {
                    warnings.push(ParseWarning::general(
                        None,
                        None,
                        format!("unrecognized curl flag `{other}` ignored"),
                    ));
                }
            }
            continue;
        }

        // Short flag or combined short flags (e.g. `-sSL`, `-XPOST`, `-H'Accept: */*'`).
        let chars: Vec<char> = token[1..].chars().collect();
        let mut ci = 0;
        while ci < chars.len() {
            let ch = chars[ci];
            ci += 1;

            let take_short_value =
                |ci: &mut usize, idx: &mut usize, ch: char| -> Result<String, CollectionError> {
                    if *ci < chars.len() {
                        let rest: String = chars[*ci..].iter().collect();
                        *ci = chars.len();
                        Ok(rest)
                    } else if *idx < tokens.len() {
                        let value = tokens[*idx].clone();
                        *idx += 1;
                        Ok(value)
                    } else {
                        Err(CollectionError::InvalidCurl(format!(
                            "flag `-{ch}` requires a value"
                        )))
                    }
                };

            match ch {
                'X' => {
                    let value = take_short_value(&mut ci, &mut idx, ch)?;
                    method = Some(parse_method(&value)?);
                }
                'H' => {
                    let value = take_short_value(&mut ci, &mut idx, ch)?;
                    push_header(&value, &mut headers, &mut warnings);
                }
                'd' => {
                    let value = take_short_value(&mut ci, &mut idx, ch)?;
                    if value.starts_with('@') {
                        warnings.push(ParseWarning::general(
                            None,
                            None,
                            format!(
                                "file-backed curl payload `{value}` is stored literally; file loading is not performed during curl parsing"
                            ),
                        ));
                    }
                    raw_data.push(value);
                }
                'F' => {
                    let value = take_short_value(&mut ci, &mut idx, ch)?;
                    form_fields.push(parse_form_field(&value, false)?);
                }
                'G' => {
                    force_get = true;
                }
                'I' => {
                    method = Some(HttpMethod::Head);
                }
                'u' => {
                    let value = take_short_value(&mut ci, &mut idx, ch)?;
                    auth = parse_basic_auth(&value);
                }
                'A' => {
                    let value = take_short_value(&mut ci, &mut idx, ch)?;
                    headers.push(KeyValue::new("User-Agent", value));
                }
                'e' => {
                    let value = take_short_value(&mut ci, &mut idx, ch)?;
                    headers.push(KeyValue::new("Referer", value));
                }
                'b' => {
                    let value = take_short_value(&mut ci, &mut idx, ch)?;
                    headers.push(KeyValue::new("Cookie", value));
                }
                'L' => {
                    settings.follow_redirects = Some(true);
                }
                'm' => {
                    let value = take_short_value(&mut ci, &mut idx, ch)?;
                    settings.timeout_ms = Some(parse_seconds_to_ms(&value, "-m")?);
                }
                's' | 'S' | 'i' | 'v' | 'f' | 'g' | 'N' => {}
                'k' => {
                    warnings.push(ParseWarning::general(
                        None,
                        None,
                        "curl flag `-k` is not applied; TLS certificate verification remains enabled",
                    ));
                }
                'x' | 'o' | 'E' => {
                    let _ = take_short_value(&mut ci, &mut idx, ch)?;
                    warnings.push(ParseWarning::general(
                        None,
                        None,
                        format!("curl flag `-{ch}` is not applied"),
                    ));
                }
                'O' => {
                    warnings.push(ParseWarning::general(
                        None,
                        None,
                        "curl flag `-O` is not applied",
                    ));
                }
                other => {
                    warnings.push(ParseWarning::general(
                        None,
                        None,
                        format!("unrecognized curl flag `-{other}` ignored"),
                    ));
                }
            }
        }
    }

    let url = url.ok_or_else(|| CollectionError::InvalidCurl("missing URL".to_owned()))?;

    let has_body_input = json_data.is_some() || !raw_data.is_empty() || !form_fields.is_empty();
    let body = if force_get {
        for entry in &raw_data {
            for part in entry.split('&').filter(|p| !p.is_empty()) {
                let (name, value) = part.split_once('=').unwrap_or((part, ""));
                params.push(Param {
                    name: name.to_owned(),
                    value: value.to_owned(),
                    kind: ParamKind::Query,
                    disabled: false,
                });
            }
        }
        RequestBody::None
    } else if let Some(json) = json_data {
        ensure_header(&mut headers, "Content-Type", "application/json");
        ensure_header(&mut headers, "Accept", "application/json");
        RequestBody::Json(json)
    } else if !form_fields.is_empty() {
        RequestBody::MultipartForm(form_fields)
    } else if !raw_data.is_empty() {
        let joined = raw_data.join("&");
        classify_raw_body(joined, &headers)
    } else {
        RequestBody::None
    };

    let resolved_method = if force_get {
        method.unwrap_or(HttpMethod::Get)
    } else if let Some(explicit) = method {
        explicit
    } else if has_body_input {
        HttpMethod::Post
    } else {
        HttpMethod::Get
    };

    let effective_auth = match &auth {
        AuthConfig::Basic { username, password } => ResolvedAuth::Basic {
            username: username.clone(),
            password: password.clone(),
        },
        AuthConfig::Bearer { token } => ResolvedAuth::Bearer {
            token: token.clone(),
        },
        AuthConfig::ApiKey {
            key,
            value,
            placement,
        } => ResolvedAuth::ApiKey {
            key: key.clone(),
            value: value.clone(),
            placement: *placement,
        },
        AuthConfig::None | AuthConfig::Inherit => ResolvedAuth::None,
        AuthConfig::Unsupported { auth_type, line } => ResolvedAuth::Unsupported {
            auth_type: auth_type.clone(),
            source_file: None,
            line: *line,
        },
    };

    let mut request = RequestSpec::new(format!("{resolved_method} {url}"), resolved_method, url);
    request.headers = headers;
    request.params = params;
    request.auth = auth;
    request.effective_auth = effective_auth;
    request.body = body;
    request.settings = settings;

    Ok(ParsedCurl { request, warnings })
}

fn is_curl_binary(token: &str) -> bool {
    let base = token.rsplit(['/', '\\']).next().unwrap_or(token);
    base.eq_ignore_ascii_case("curl") || base.eq_ignore_ascii_case("curl.exe")
}

fn parse_method(raw: &str) -> Result<HttpMethod, CollectionError> {
    HttpMethod::from_str(raw).map_err(CollectionError::InvalidCurl)
}

fn push_header(raw: &str, headers: &mut Vec<KeyValue>, warnings: &mut Vec<ParseWarning>) {
    if let Some((name, value)) = raw.split_once(':') {
        let name = name.trim();
        if name.is_empty() {
            warnings.push(ParseWarning::general(
                None,
                None,
                format!("ignoring malformed header `{raw}` with empty name"),
            ));
            return;
        }
        headers.push(KeyValue::new(name, value.trim()));
    } else if let Some(name) = raw.strip_suffix(';') {
        // curl sends an empty header when written as `-H 'X-Empty;'`.
        let name = name.trim();
        if !name.is_empty() {
            headers.push(KeyValue::new(name, ""));
        }
    } else {
        warnings.push(ParseWarning::general(
            None,
            None,
            format!("ignoring malformed header `{raw}` (missing `:`)"),
        ));
    }
}

fn ensure_header(headers: &mut Vec<KeyValue>, name: &str, value: &str) {
    if !headers.iter().any(|h| h.name.eq_ignore_ascii_case(name)) {
        headers.push(KeyValue::new(name, value));
    }
}

fn parse_basic_auth(raw: &str) -> AuthConfig {
    let (username, password) = raw.split_once(':').unwrap_or((raw, ""));
    AuthConfig::Basic {
        username: username.to_owned(),
        password: password.to_owned(),
    }
}

fn parse_form_field(raw: &str, literal: bool) -> Result<MultipartField, CollectionError> {
    let Some((name, value)) = raw.split_once('=') else {
        return Err(CollectionError::InvalidCurl(format!(
            "invalid multipart form field `{raw}` (expected `name=value`)"
        )));
    };
    let field_value = if !literal {
        if let Some(path) = value.strip_prefix('@') {
            MultipartValue::Files(vec![path.to_owned()])
        } else {
            MultipartValue::Text(value.to_owned())
        }
    } else {
        MultipartValue::Text(value.to_owned())
    };
    Ok(MultipartField {
        name: name.to_owned(),
        value: field_value,
        disabled: false,
    })
}

fn parse_seconds_to_ms(raw: &str, flag: &str) -> Result<u64, CollectionError> {
    let secs: f64 = raw
        .parse()
        .map_err(|_| CollectionError::InvalidCurl(format!("invalid `{flag}` timeout `{raw}`")))?;
    if !secs.is_finite() || secs < 0.0 {
        return Err(CollectionError::InvalidCurl(format!(
            "invalid `{flag}` timeout `{raw}`"
        )));
    }
    Ok((secs * 1000.0).round() as u64)
}

fn classify_raw_body(body: String, headers: &[KeyValue]) -> RequestBody {
    let content_type = headers
        .iter()
        .rev()
        .find(|h| h.name.eq_ignore_ascii_case("content-type"))
        .map(|h| h.value.to_ascii_lowercase());

    match content_type.as_deref() {
        Some(ct) if ct.contains("json") => RequestBody::Json(body),
        Some(ct) if ct.contains("xml") => RequestBody::Xml(body),
        Some(ct) if ct.contains("x-www-form-urlencoded") => {
            let fields = body
                .split('&')
                .filter(|pair| !pair.is_empty())
                .map(|pair| {
                    let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
                    KeyValue::new(k, v)
                })
                .collect();
            RequestBody::FormUrlEncoded(fields)
        }
        Some(ct) if ct.contains("text/") => RequestBody::Text(body),
        None => {
            let trimmed = body.trim_start();
            if trimmed.starts_with('{') || trimmed.starts_with('[') {
                RequestBody::Json(body)
            } else {
                RequestBody::Text(body)
            }
        }
        Some(_) => RequestBody::Text(body),
    }
}

/// Tokenizes a POSIX-like shell command string, supporting single quotes,
/// double quotes, ANSI-C `$'...'` quotes, and `\` line continuations.
fn tokenize_shell(input: &str) -> Result<Vec<String>, CollectionError> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            c if c.is_whitespace() => {
                if in_token {
                    tokens.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            '\\' => match chars.peek().copied() {
                Some('\n') => {
                    chars.next();
                }
                Some('\r') => {
                    chars.next();
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                }
                Some(escaped) => {
                    chars.next();
                    current.push(escaped);
                    in_token = true;
                }
                None => {
                    current.push('\\');
                    in_token = true;
                }
            },
            '\'' => {
                in_token = true;
                let mut closed = false;
                for c in chars.by_ref() {
                    if c == '\'' {
                        closed = true;
                        break;
                    }
                    current.push(c);
                }
                if !closed {
                    return Err(CollectionError::InvalidCurl(
                        "unterminated single quote".to_owned(),
                    ));
                }
            }
            '"' => {
                in_token = true;
                let mut closed = false;
                while let Some(c) = chars.next() {
                    match c {
                        '"' => {
                            closed = true;
                            break;
                        }
                        '\\' => match chars.peek().copied() {
                            Some(esc @ ('"' | '\\' | '$' | '`')) => {
                                chars.next();
                                current.push(esc);
                            }
                            Some('\n') => {
                                chars.next();
                            }
                            Some('\r') => {
                                chars.next();
                                if chars.peek() == Some(&'\n') {
                                    chars.next();
                                }
                            }
                            _ => current.push('\\'),
                        },
                        other => current.push(other),
                    }
                }
                if !closed {
                    return Err(CollectionError::InvalidCurl(
                        "unterminated double quote".to_owned(),
                    ));
                }
            }
            '$' if chars.peek() == Some(&'\'') => {
                chars.next();
                in_token = true;
                let mut closed = false;
                while let Some(c) = chars.next() {
                    match c {
                        '\'' => {
                            closed = true;
                            break;
                        }
                        '\\' => match chars.next() {
                            Some('n') => current.push('\n'),
                            Some('r') => current.push('\r'),
                            Some('t') => current.push('\t'),
                            Some('\\') => current.push('\\'),
                            Some('\'') => current.push('\''),
                            Some('"') => current.push('"'),
                            Some('x') => {
                                if let Some(decoded) = read_hex_escape(&mut chars, 2) {
                                    current.push(decoded);
                                }
                            }
                            Some('u') => {
                                if let Some(decoded) = read_hex_escape(&mut chars, 4) {
                                    current.push(decoded);
                                }
                            }
                            Some(other) => {
                                current.push('\\');
                                current.push(other);
                            }
                            None => break,
                        },
                        other => current.push(other),
                    }
                }
                if !closed {
                    return Err(CollectionError::InvalidCurl(
                        "unterminated ANSI-C quote".to_owned(),
                    ));
                }
            }
            other => {
                current.push(other);
                in_token = true;
            }
        }
    }

    if in_token {
        tokens.push(current);
    }

    Ok(tokens)
}

fn read_hex_escape(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    max_digits: usize,
) -> Option<char> {
    let mut hex = String::new();
    for _ in 0..max_digits {
        match chars.peek().copied() {
            Some(c) if c.is_ascii_hexdigit() => {
                hex.push(c);
                chars.next();
            }
            _ => break,
        }
    }
    if hex.is_empty() {
        return None;
    }
    u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multiline_json_post_with_headers_and_auth() {
        let cmd = r#"
curl -sSL -X POST 'https://api.example.com/v1/orders' \
  -H 'Content-Type: application/json' \
  -H 'X-Trace-Id: abc-123' \
  -u 'alice:s3cr3t' \
  --max-time 2.5 \
  --data-raw '{"item":"book","qty":2}'
"#;
        let parsed = parse_curl(cmd).unwrap();
        assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);
        assert_eq!(parsed.request.method, HttpMethod::Post);
        assert_eq!(parsed.request.url, "https://api.example.com/v1/orders");
        assert_eq!(
            parsed.request.body,
            RequestBody::Json(r#"{"item":"book","qty":2}"#.to_owned())
        );
        assert_eq!(
            parsed.request.effective_auth,
            ResolvedAuth::Basic {
                username: "alice".to_owned(),
                password: "s3cr3t".to_owned(),
            }
        );
        assert_eq!(parsed.request.settings.follow_redirects, Some(true));
        assert_eq!(parsed.request.settings.timeout_ms, Some(2500));
        assert_eq!(parsed.request.headers.len(), 2);
    }

    #[test]
    fn parses_chrome_ansi_c_quoted_body_and_defaults_to_post() {
        let cmd = r#"curl 'https://api.example.com/login' -H 'content-type: application/json' --data-raw $'{"user":"a\'b",\n"ok":true}'"#;
        let parsed = parse_curl(cmd).unwrap();
        assert_eq!(parsed.request.method, HttpMethod::Post);
        assert_eq!(
            parsed.request.body,
            RequestBody::Json("{\"user\":\"a'b\",\n\"ok\":true}".to_owned())
        );
    }

    #[test]
    fn parses_get_with_query_data_and_json_shorthand() {
        let get_parsed =
            parse_curl("curl -G https://api.example.com/search -d q=rust -d page=2").unwrap();
        assert_eq!(get_parsed.request.method, HttpMethod::Get);
        assert_eq!(get_parsed.request.body, RequestBody::None);
        assert_eq!(get_parsed.request.params.len(), 2);
        assert_eq!(get_parsed.request.params[0].name, "q");
        assert_eq!(get_parsed.request.params[0].value, "rust");

        let json_parsed =
            parse_curl(r#"curl --json '{"ping":true}' https://api.example.com/ping"#).unwrap();
        assert_eq!(json_parsed.request.method, HttpMethod::Post);
        assert_eq!(
            json_parsed.request.body,
            RequestBody::Json(r#"{"ping":true}"#.to_owned())
        );
        assert!(
            json_parsed
                .request
                .headers
                .iter()
                .any(|h| h.name.eq_ignore_ascii_case("content-type")
                    && h.value == "application/json")
        );
    }

    #[test]
    fn warns_on_non_applied_and_unknown_flags() {
        let parsed = parse_curl("curl -k --unknown-flag https://api.example.com/health").unwrap();
        assert_eq!(parsed.request.method, HttpMethod::Get);
        assert_eq!(parsed.warnings.len(), 2);
    }

    #[test]
    fn rejects_unterminated_quotes_and_missing_url() {
        assert!(parse_curl("curl 'https://example.com").is_err());
        assert!(parse_curl("curl -H 'Accept: */*'").is_err());
    }
}
