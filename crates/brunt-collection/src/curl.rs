use std::str::FromStr;

use crate::{
    AuthConfig, CollectionError, HttpMethod, KeyValue, MultipartField, MultipartValue, Param,
    ParamKind, ParseWarning, ParsedCurl, RequestBody, RequestSettings, RequestSpec, ResolvedAuth,
};

enum RawDataEntry {
    /// From `-d`, `--data`, `--data-raw`, `--data-binary`, `--data-ascii`, or a file-backed `@file`.
    Raw { value: String, file_backed: bool },
    /// From `--data-urlencode name=content`.
    UrlEncodePair { name: String, value: String },
    /// From `--data-urlencode content` or `--data-urlencode =content` (no field name).
    UrlEncodeValue(String),
}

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
    let mut cookies: Vec<String> = Vec::new();
    let mut params: Vec<Param> = Vec::new();
    let mut auth = AuthConfig::None;
    let mut settings = RequestSettings::default();
    let mut warnings: Vec<ParseWarning> = Vec::new();

    let mut raw_data: Vec<RawDataEntry> = Vec::new();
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
                    let file_backed = flag != "--data-raw" && value.starts_with('@');
                    if file_backed {
                        warnings.push(ParseWarning::general(
                            None,
                            None,
                            format!(
                                "file-backed curl payload `{value}` is stored literally; file loading is not performed during curl parsing"
                            ),
                        ));
                    }
                    raw_data.push(RawDataEntry::Raw { value, file_backed });
                }
                "--data-urlencode" => {
                    let value = take_value(&mut idx, inline_value, flag)?;
                    raw_data.push(parse_urlencode_arg(&value, &mut warnings));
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
                    push_cookie(&value, &mut cookies);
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
                    let file_backed = value.starts_with('@');
                    if file_backed {
                        warnings.push(ParseWarning::general(
                            None,
                            None,
                            format!(
                                "file-backed curl payload `{value}` is stored literally; file loading is not performed during curl parsing"
                            ),
                        ));
                    }
                    raw_data.push(RawDataEntry::Raw { value, file_backed });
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
                    push_cookie(&value, &mut cookies);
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

    if !cookies.is_empty() {
        headers.push(KeyValue::new("Cookie", cookies.join("; ")));
    }

    let has_body_input = json_data.is_some() || !raw_data.is_empty() || !form_fields.is_empty();
    let body = if force_get {
        for entry in &raw_data {
            match entry {
                RawDataEntry::UrlEncodePair { name, value } => {
                    params.push(Param {
                        name: name.clone(),
                        value: value.clone(),
                        kind: ParamKind::Query,
                        disabled: false,
                    });
                }
                RawDataEntry::UrlEncodeValue(value) => {
                    params.push(Param {
                        name: value.clone(),
                        value: String::new(),
                        kind: ParamKind::Query,
                        disabled: false,
                    });
                }
                RawDataEntry::Raw { value, .. } => {
                    for part in value.split('&').filter(|p| !p.is_empty()) {
                        let (raw_k, raw_v) = part.split_once('=').unwrap_or((part, ""));
                        let name = percent_decode_form(raw_k).unwrap_or_else(|_| raw_k.to_owned());
                        let value = percent_decode_form(raw_v).unwrap_or_else(|_| raw_v.to_owned());
                        params.push(Param {
                            name,
                            value,
                            kind: ParamKind::Query,
                            disabled: false,
                        });
                    }
                }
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
        classify_raw_body(&raw_data, &mut headers)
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

fn push_cookie(raw: &str, cookies: &mut Vec<String>) {
    let trimmed = raw.trim().trim_end_matches(';').trim();
    if !trimmed.is_empty() {
        cookies.push(trimmed.to_owned());
    }
}

fn parse_urlencode_arg(raw: &str, warnings: &mut Vec<ParseWarning>) -> RawDataEntry {
    let eq_pos = raw.find('=');
    let at_pos = raw.find('@');

    // curl treats `=` before `@` (e.g. `email=a@b.com`) as `name=content`, not a file reference.
    if let Some(eq) = eq_pos {
        if at_pos.is_none_or(|at| eq < at) {
            let (name, rest) = raw.split_at(eq);
            let value = &rest[1..];
            if name.is_empty() {
                return RawDataEntry::UrlEncodeValue(value.to_owned());
            }
            return RawDataEntry::UrlEncodePair {
                name: name.to_owned(),
                value: value.to_owned(),
            };
        }
    }

    if at_pos.is_some() {
        warnings.push(ParseWarning::general(
            None,
            None,
            format!(
                "file-backed curl payload `{raw}` is stored literally; file loading is not performed during curl parsing"
            ),
        ));
        return RawDataEntry::Raw {
            value: raw.to_owned(),
            file_backed: true,
        };
    }

    RawDataEntry::UrlEncodeValue(raw.to_owned())
}

fn percent_encode(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

fn percent_decode_form(input: &str) -> Result<String, ()> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err(());
                }
                let hi = hex_val(bytes[i + 1]).ok_or(())?;
                let lo = hex_val(bytes[i + 2]).ok_or(())?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| ())
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn join_encoded_entries(entries: &[RawDataEntry]) -> String {
    entries
        .iter()
        .map(|entry| match entry {
            RawDataEntry::Raw { value, .. } => value.clone(),
            RawDataEntry::UrlEncodePair { name, value } => {
                format!("{name}={}", percent_encode(value))
            }
            RawDataEntry::UrlEncodeValue(value) => percent_encode(value),
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn try_entries_to_form_fields(entries: &[RawDataEntry]) -> Option<Vec<KeyValue>> {
    let mut fields = Vec::new();
    for entry in entries {
        match entry {
            RawDataEntry::Raw {
                file_backed: true, ..
            }
            | RawDataEntry::UrlEncodeValue(_) => return None,
            RawDataEntry::UrlEncodePair { name, value } => {
                fields.push(KeyValue::new(name.clone(), value.clone()));
            }
            RawDataEntry::Raw {
                value,
                file_backed: false,
            } => {
                if value.is_empty() {
                    return None;
                }
                for part in value.split('&').filter(|p| !p.is_empty()) {
                    let (raw_k, raw_v) = part.split_once('=')?;
                    let k = percent_decode_form(raw_k).ok()?;
                    let v = percent_decode_form(raw_v).ok()?;
                    fields.push(KeyValue::new(k, v));
                }
            }
        }
    }
    if fields.is_empty() {
        None
    } else {
        Some(fields)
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

fn classify_raw_body(entries: &[RawDataEntry], headers: &mut Vec<KeyValue>) -> RequestBody {
    let content_type = headers
        .iter()
        .rev()
        .find(|h| h.name.eq_ignore_ascii_case("content-type"))
        .map(|h| h.value.to_ascii_lowercase());

    match content_type.as_deref() {
        Some(ct) if ct.contains("json") => RequestBody::Json(join_encoded_entries(entries)),
        Some(ct) if ct.contains("xml") => RequestBody::Xml(join_encoded_entries(entries)),
        Some(ct) if ct.contains("x-www-form-urlencoded") => {
            if let Some(fields) = try_entries_to_form_fields(entries) {
                RequestBody::FormUrlEncoded(fields)
            } else {
                RequestBody::Text(join_encoded_entries(entries))
            }
        }
        Some(_) => RequestBody::Text(join_encoded_entries(entries)),
        None => {
            let has_urlencode = entries.iter().any(|e| {
                matches!(
                    e,
                    RawDataEntry::UrlEncodePair { .. } | RawDataEntry::UrlEncodeValue(_)
                )
            });
            if !has_urlencode {
                let joined = join_encoded_entries(entries);
                let trimmed = joined.trim_start();
                if trimmed.starts_with('{') || trimmed.starts_with('[') {
                    return RequestBody::Json(joined);
                }
            }
            ensure_header(headers, "Content-Type", "application/x-www-form-urlencoded");
            if let Some(fields) = try_entries_to_form_fields(entries) {
                RequestBody::FormUrlEncoded(fields)
            } else {
                RequestBody::Text(join_encoded_entries(entries))
            }
        }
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

    #[test]
    fn joins_multiple_cookie_flags_with_semicolon_space() {
        let parsed = parse_curl(
            "curl -b 'session=abc' --cookie 'theme=dark;' -b 'lang=en' https://api.example.com/me",
        )
        .unwrap();
        assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);
        let cookies: Vec<KeyValue> = parsed
            .request
            .effective_headers()
            .into_iter()
            .filter(|h| h.name.eq_ignore_ascii_case("cookie"))
            .collect();
        assert_eq!(cookies.len(), 1);
        assert_eq!(cookies[0].value, "session=abc; theme=dark; lang=en");
    }

    #[test]
    fn defaults_data_flags_to_form_urlencoded_unless_sniffed_as_json() {
        let form = parse_curl("curl -d a=1 -d b=2 https://api.example.com/form").unwrap();
        assert!(form.warnings.is_empty(), "{:?}", form.warnings);
        assert_eq!(form.request.method, HttpMethod::Post);
        assert!(
            form.request
                .headers
                .iter()
                .any(|h| h.name.eq_ignore_ascii_case("content-type")
                    && h.value == "application/x-www-form-urlencoded")
        );
        assert_eq!(
            form.request.body,
            RequestBody::FormUrlEncoded(vec![KeyValue::new("a", "1"), KeyValue::new("b", "2")])
        );

        let json = parse_curl(r#"curl -d '{"ok":true}' https://api.example.com/ping"#).unwrap();
        assert_eq!(
            json.request.body,
            RequestBody::Json(r#"{"ok":true}"#.to_owned())
        );
        assert!(
            !json
                .request
                .headers
                .iter()
                .any(|h| h.name.eq_ignore_ascii_case("content-type"))
        );

        let raw = parse_curl("curl -d 'plain payload' https://api.example.com/echo").unwrap();
        assert!(
            raw.request
                .headers
                .iter()
                .any(|h| h.name.eq_ignore_ascii_case("content-type")
                    && h.value == "application/x-www-form-urlencoded")
        );
        assert_eq!(
            raw.request.body,
            RequestBody::Text("plain payload".to_owned())
        );
    }

    #[test]
    fn handles_data_urlencode_variants_and_file_warnings() {
        // Logical name=value pairs (with spaces, &, =, and @ after =) stay consistent with FormUrlEncoded.
        let form = parse_curl(
            r#"curl --data-urlencode "msg=hello world" --data-urlencode "q=a&b=c" --data-urlencode "email=alice@example.com" -d "extra=one%20two" https://api.example.com/form"#,
        )
        .unwrap();
        assert!(form.warnings.is_empty(), "{:?}", form.warnings);
        assert!(
            form.request
                .headers
                .iter()
                .any(|h| h.name.eq_ignore_ascii_case("content-type")
                    && h.value == "application/x-www-form-urlencoded")
        );
        assert_eq!(
            form.request.body,
            RequestBody::FormUrlEncoded(vec![
                KeyValue::new("msg", "hello world"),
                KeyValue::new("q", "a&b=c"),
                KeyValue::new("email", "alice@example.com"),
                KeyValue::new("extra", "one two"),
            ])
        );

        // Bare value (`content` or `=content`) and non-form Content-Type percent-encode directly.
        let bare = parse_curl(r#"curl --data-urlencode "hello world" https://api.example.com/raw"#)
            .unwrap();
        assert_eq!(
            bare.request.body,
            RequestBody::Text("hello%20world".to_owned())
        );
        assert!(
            bare.request
                .headers
                .iter()
                .any(|h| h.name.eq_ignore_ascii_case("content-type")
                    && h.value == "application/x-www-form-urlencoded")
        );

        let leading_eq =
            parse_curl(r#"curl --data-urlencode "=a=b&c" https://api.example.com/raw"#).unwrap();
        assert_eq!(
            leading_eq.request.body,
            RequestBody::Text("a%3Db%26c".to_owned())
        );

        let explicit_text = parse_curl(
            r#"curl -H 'Content-Type: text/plain' --data-urlencode "msg=hello world" https://api.example.com/raw"#,
        )
        .unwrap();
        assert_eq!(
            explicit_text.request.body,
            RequestBody::Text("msg=hello%20world".to_owned())
        );

        // `-G` with `--data-urlencode` preserves `&` inside query param values.
        let get = parse_curl(
            r#"curl -G --data-urlencode "q=hello world&more" https://api.example.com/search"#,
        )
        .unwrap();
        assert_eq!(get.request.method, HttpMethod::Get);
        assert_eq!(get.request.params.len(), 1);
        assert_eq!(get.request.params[0].name, "q");
        assert_eq!(get.request.params[0].value, "hello world&more");

        // File-backed `name@file` and `@file` emit warnings just like `-d @file`.
        let file_named =
            parse_curl("curl --data-urlencode notes@body.txt https://api.example.com/form")
                .unwrap();
        assert_eq!(file_named.warnings.len(), 1);
        assert!(file_named.warnings[0].message.contains("notes@body.txt"));
        assert_eq!(
            file_named.request.body,
            RequestBody::Text("notes@body.txt".to_owned())
        );

        let file_bare =
            parse_curl("curl --data-urlencode @body.txt https://api.example.com/form").unwrap();
        assert_eq!(file_bare.warnings.len(), 1);
        assert!(file_bare.warnings[0].message.contains("@body.txt"));
    }
}
