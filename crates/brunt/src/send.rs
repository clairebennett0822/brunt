use std::fmt::Write as _;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use brunt_collection::{
    HttpMethod, KeyValue, RequestBody, RequestSpec, load_request_file, parse_curl,
};
use brunt_http::{
    Client, ClientConfig, HeaderMap, HttpRequest, HttpResponse, HttpVersion, PhaseTimings, Version,
    header,
};
use brunt_plan::{
    ActionOutcome, AssertionResult, ExecutionPlan, PlanOptions, VarStore, compile_loaded_request,
    compile_request,
};
use brunt_report::{EXIT_OK, EXIT_THRESHOLD_FAILED, EXIT_USAGE_ERROR, format_duration_ms};
use serde::Serialize;

use crate::check::detect_legacy_bru_message;
use crate::cli::SendArgs;
use crate::redact::Redactor;

#[derive(Debug, Serialize)]
struct SendJsonOutput {
    redacted: bool,
    request: RequestJson,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    redirects: Vec<RedirectJson>,
    response: ResponseJson,
    timings_ms: TimingsJson,
    connection_reused: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    actions: Vec<ActionJson>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    assertions: Vec<AssertionJson>,
}

#[derive(Debug, Serialize)]
struct RequestJson {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: String,
    body_bytes: usize,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    body_binary: bool,
}

#[derive(Debug, Serialize)]
struct RedirectJson {
    status: u16,
    url: String,
    total_ms: f64,
}

#[derive(Debug, Serialize)]
struct ResponseJson {
    version: String,
    status: u16,
    reason: String,
    url: String,
    headers: Vec<(String, String)>,
    body: String,
    body_bytes: usize,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    body_binary: bool,
}

#[derive(Debug, Serialize)]
struct TimingsJson {
    dns: f64,
    connect: f64,
    tls: f64,
    ttfb: f64,
    total: f64,
}

#[derive(Debug, Serialize)]
struct ActionJson {
    phase: &'static str,
    variable: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<String>,
}

#[derive(Debug, Serialize)]
struct AssertionJson {
    expression: String,
    operator: String,
    expected: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    actual: Option<String>,
    passed: bool,
    message: String,
}

pub fn run(args: SendArgs) -> ExitCode {
    let mut options = PlanOptions::default();
    if let Some(env) = &args.env {
        options = options.with_env(env.clone());
    }
    for (k, v) in &args.vars {
        options = options.with_var(k.clone(), v.clone());
    }

    let (plan, parse_warnings) = match build_plan(&args, &options) {
        Ok(res) => res,
        Err(msg) => {
            eprintln!("error: {msg}");
            return ExitCode::from(EXIT_USAGE_ERROR);
        }
    };

    let Some(step) = plan.steps.first() else {
        eprintln!("error: compiled plan contains no request step");
        return ExitCode::from(EXIT_USAGE_ERROR);
    };

    let mut vu = plan.new_vu_state();
    let (mut http_req, before_outcomes) = match step.prepare(&mut vu) {
        Ok(prepared) => prepared,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::from(EXIT_USAGE_ERROR);
        }
    };

    // Explicit CLI timeout / max-redirects flags override YAML per-request settings.
    if let Some(timeout) = args.timeout {
        http_req.timeout = Some(timeout);
    }
    if let Some(max_redirects) = args.max_redirects {
        http_req.max_redirects = Some(max_redirects);
    }

    let version = if args.http1 {
        HttpVersion::Http1
    } else if args.http2 {
        HttpVersion::Http2
    } else {
        HttpVersion::Auto
    };

    let mut client_cfg = ClientConfig {
        version,
        ..ClientConfig::default()
    };
    if let Some(timeout) = args.timeout {
        client_cfg.timeout = timeout;
    }
    if let Some(connect_timeout) = args.connect_timeout {
        client_cfg.connect_timeout = connect_timeout;
    }
    if let Some(max_redirects) = args.max_redirects {
        client_cfg.max_redirects = max_redirects;
    }

    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("error: failed to initialize async runtime: {err}");
            return ExitCode::from(EXIT_USAGE_ERROR);
        }
    };

    let client = match Client::new(client_cfg) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("error: failed to initialize HTTP client: {err}");
            return ExitCode::from(EXIT_USAGE_ERROR);
        }
    };

    let sent_snapshot = http_req.clone();
    let response = match runtime.block_on(async {
        let mut session = client.session();
        session.send(http_req).await
    }) {
        Ok(resp) => resp,
        Err(err) => {
            let redactor = Redactor::new(!args.show_secrets, plan.secret_values(&vu));
            eprintln!("error: {}", redactor.redact_text(&err.to_string()));
            return ExitCode::from(EXIT_THRESHOLD_FAILED);
        }
    };

    let outcome = step.apply_response(&response, &mut vu);
    let redactor = Redactor::new(!args.show_secrets, plan.secret_values(&vu));

    let mut all_warnings: Vec<String> = parse_warnings;
    all_warnings.extend(plan.warnings.iter().map(ToString::to_string));

    if args.json {
        let output = build_json_output(
            !args.show_secrets,
            &sent_snapshot,
            &response,
            &all_warnings,
            &before_outcomes,
            &outcome.actions,
            &outcome.assertions,
            &vu,
            &redactor,
        );
        match serde_json::to_string_pretty(&output) {
            Ok(json) => println!("{json}"),
            Err(err) => {
                eprintln!("error: failed to serialize send output: {err}");
                return ExitCode::from(EXIT_USAGE_ERROR);
            }
        }
    } else {
        print!(
            "{}",
            format_send_text(
                &sent_snapshot,
                &response,
                &all_warnings,
                &before_outcomes,
                &outcome.actions,
                &outcome.assertions,
                &vu,
                &redactor,
            )
        );
    }

    if outcome.all_assertions_passed() {
        ExitCode::from(EXIT_OK)
    } else {
        ExitCode::from(EXIT_THRESHOLD_FAILED)
    }
}

fn build_plan(
    args: &SendArgs,
    options: &PlanOptions,
) -> Result<(ExecutionPlan, Vec<String>), String> {
    if let Some(curl_cmd) = &args.curl {
        return build_from_curl(curl_cmd, args, options);
    }

    let target = args
        .target
        .as_deref()
        .ok_or_else(|| "missing target (provide a request file, URL, or `--curl`)".to_owned())?;

    let trimmed = target.trim();
    if is_curl_command(trimmed) {
        return build_from_curl(trimmed, args, options);
    }

    if is_http_url(trimmed) {
        let method = match args.method.as_deref() {
            Some(m) => m.parse::<HttpMethod>().map_err(|e| e.to_string())?,
            None if args.data.is_some() => HttpMethod::Post,
            None => HttpMethod::Get,
        };
        let mut spec = RequestSpec::new(trimmed, method, trimmed);
        apply_cli_overrides(&mut spec, args)?;
        let plan = compile_request(&spec, None, options).map_err(|e| e.to_string())?;
        return Ok((plan, Vec::new()));
    }

    let path = Path::new(trimmed);
    if !path.exists() {
        return Err(format!("request file `{}` does not exist", path.display()));
    }
    if path.is_dir() {
        return Err(format!(
            "`{}` is a directory; pass a single request YAML file to `brunt send` (or use `brunt check` on a collection directory)",
            path.display()
        ));
    }
    if let Some(legacy_msg) = detect_legacy_bru_message(path) {
        return Err(legacy_msg);
    }

    let mut loaded = load_request_file(path).map_err(|e| e.to_string())?;
    apply_cli_overrides(&mut loaded.request, args)?;
    let plan = compile_loaded_request(&loaded, options).map_err(|e| e.to_string())?;
    Ok((plan, Vec::new()))
}

fn build_from_curl(
    cmd: &str,
    args: &SendArgs,
    options: &PlanOptions,
) -> Result<(ExecutionPlan, Vec<String>), String> {
    let mut parsed = parse_curl(cmd).map_err(|e| e.to_string())?;
    let warnings = parsed.warnings.iter().map(ToString::to_string).collect();
    apply_cli_overrides(&mut parsed.request, args)?;
    let plan = compile_request(&parsed.request, None, options).map_err(|e| e.to_string())?;
    Ok((plan, warnings))
}

fn apply_cli_overrides(spec: &mut RequestSpec, args: &SendArgs) -> Result<(), String> {
    if let Some(method_str) = &args.method {
        spec.method = method_str
            .parse::<HttpMethod>()
            .map_err(|e| e.to_string())?;
    }
    if !args.headers.is_empty() {
        spec.headers.retain(|h| {
            !args
                .headers
                .iter()
                .any(|(name, _)| h.name.eq_ignore_ascii_case(name))
        });
        for (name, value) in &args.headers {
            spec.headers
                .push(KeyValue::new(name.clone(), value.clone()));
        }
    }
    if let Some(data) = &args.data {
        let ct = spec
            .effective_headers()
            .into_iter()
            .rev()
            .find(|h| h.name.eq_ignore_ascii_case("content-type"))
            .map(|h| h.value.to_ascii_lowercase());
        spec.body = match ct.as_deref() {
            Some(c) if c.contains("json") => RequestBody::Json(data.clone()),
            Some(c) if c.contains("xml") => RequestBody::Xml(data.clone()),
            Some(_) => RequestBody::Text(data.clone()),
            None if data.trim_start().starts_with(['{', '[']) => RequestBody::Json(data.clone()),
            None => RequestBody::Text(data.clone()),
        };
    }
    Ok(())
}

/// Whether `s` is a command such as `curl https://example.com`, also if it was
/// pasted with a line break after `curl`.
pub fn is_curl_command(s: &str) -> bool {
    s.strip_prefix("curl")
        .is_some_and(|rest| rest.starts_with(char::is_whitespace))
}

pub fn is_http_url(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://")
}

fn content_type_of(headers: &HeaderMap) -> &str {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
}

fn format_headers(headers: &HeaderMap, redactor: &Redactor) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(name, value)| {
            let val = value
                .to_str()
                .map(|s| s.to_owned())
                .unwrap_or_else(|_| format!("<{} non-UTF-8 bytes>", value.as_bytes().len()));
            let redacted = redactor.redact_header(name.as_str(), &val);
            (name.as_str().to_owned(), redacted)
        })
        .collect()
}

fn format_body(
    bytes: &[u8],
    content_type: &str,
    redactor: &Redactor,
    pretty_json: bool,
) -> (String, bool) {
    if bytes.is_empty() {
        return (String::new(), false);
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => {
            let redacted = redactor.redact_body(content_type, text);
            if pretty_json
                && (content_type.to_ascii_lowercase().contains("json")
                    || redacted.trim_start().starts_with(['{', '[']))
            {
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&redacted) {
                    if let Ok(pretty) = serde_json::to_string_pretty(&parsed) {
                        return (pretty, false);
                    }
                }
            }
            (redacted, false)
        }
        Err(_) => (format!("<binary body: {} bytes>", bytes.len()), true),
    }
}

fn format_version(version: Version) -> &'static str {
    match version {
        Version::HTTP_09 => "HTTP/0.9",
        Version::HTTP_10 => "HTTP/1.0",
        Version::HTTP_11 => "HTTP/1.1",
        Version::HTTP_2 => "HTTP/2",
        Version::HTTP_3 => "HTTP/3",
        _ => "HTTP/?",
    }
}

fn duration_ms(d: Duration) -> f64 {
    d.as_micros() as f64 / 1000.0
}

fn timings_json(t: PhaseTimings) -> TimingsJson {
    TimingsJson {
        dns: duration_ms(t.dns),
        connect: duration_ms(t.connect),
        tls: duration_ms(t.tls),
        ttfb: duration_ms(t.ttfb),
        total: duration_ms(t.total),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_json_output(
    redacted: bool,
    request: &HttpRequest,
    response: &HttpResponse,
    warnings: &[String],
    before_actions: &[ActionOutcome],
    after_actions: &[ActionOutcome],
    assertions: &[AssertionResult],
    vu: &VarStore,
    redactor: &Redactor,
) -> SendJsonOutput {
    let req_ct = content_type_of(&request.headers);
    let (req_body, req_binary) = format_body(&request.body, req_ct, redactor, false);

    let resp_ct = content_type_of(&response.headers);
    let (resp_body, resp_binary) = format_body(&response.body, resp_ct, redactor, false);

    let mut actions = Vec::with_capacity(before_actions.len() + after_actions.len());
    for a in before_actions {
        actions.push(ActionJson {
            phase: "before-request",
            variable: a.variable.clone(),
            value: a
                .value
                .as_deref()
                .map(|v| redactor.redact_var_value(&a.variable, v, vu.is_secret(&a.variable))),
        });
    }
    for a in after_actions {
        actions.push(ActionJson {
            phase: "after-response",
            variable: a.variable.clone(),
            value: a
                .value
                .as_deref()
                .map(|v| redactor.redact_var_value(&a.variable, v, vu.is_secret(&a.variable))),
        });
    }

    let assertions_json = assertions
        .iter()
        .map(|a| AssertionJson {
            expression: a.expression.clone(),
            operator: a.operator.clone(),
            expected: redactor.redact_text(&a.expected),
            actual: a.actual.as_deref().map(|v| redactor.redact_text(v)),
            passed: a.passed,
            message: redactor.redact_text(&a.message),
        })
        .collect();

    SendJsonOutput {
        redacted,
        request: RequestJson {
            method: request.method.as_str().to_owned(),
            url: redactor.redact_url(request.url().as_str()),
            headers: format_headers(&request.headers, redactor),
            body: req_body,
            body_bytes: request.body.len(),
            body_binary: req_binary,
        },
        redirects: response
            .redirects
            .iter()
            .map(|r| RedirectJson {
                status: r.status.as_u16(),
                url: redactor.redact_url(r.url.as_str()),
                total_ms: duration_ms(r.timings.total),
            })
            .collect(),
        response: ResponseJson {
            version: format_version(response.version).to_owned(),
            status: response.status.as_u16(),
            reason: response
                .status
                .canonical_reason()
                .unwrap_or_default()
                .to_owned(),
            url: redactor.redact_url(response.url.as_str()),
            headers: format_headers(&response.headers, redactor),
            body: resp_body,
            body_bytes: response.body.len(),
            body_binary: resp_binary,
        },
        timings_ms: timings_json(response.timings),
        connection_reused: response.connection_reused,
        warnings: warnings.to_vec(),
        actions,
        assertions: assertions_json,
    }
}

#[allow(clippy::too_many_arguments)]
fn format_send_text(
    request: &HttpRequest,
    response: &HttpResponse,
    warnings: &[String],
    before_actions: &[ActionOutcome],
    after_actions: &[ActionOutcome],
    assertions: &[AssertionResult],
    vu: &VarStore,
    redactor: &Redactor,
) -> String {
    let mut out = String::new();

    for warning in warnings {
        let _ = writeln!(out, "warning: {warning}");
    }
    if !warnings.is_empty() {
        out.push('\n');
    }

    // Request section
    let _ = writeln!(
        out,
        "> {} {}",
        request.method,
        redactor.redact_url(request.url().as_str())
    );
    for (name, val) in format_headers(&request.headers, redactor) {
        let _ = writeln!(out, "> {name}: {val}");
    }
    let req_ct = content_type_of(&request.headers);
    let (req_body, _) = format_body(&request.body, req_ct, redactor, true);
    if !req_body.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "{req_body}");
    }

    // Redirect hops (if any)
    if !response.redirects.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "Redirects:");
        for hop in &response.redirects {
            let _ = writeln!(
                out,
                "  {} {} ({})",
                hop.status.as_u16(),
                redactor.redact_url(hop.url.as_str()),
                format_duration_ms(duration_ms(hop.timings.total))
            );
        }
    }

    // Response section
    out.push('\n');
    let reason = response.status.canonical_reason().unwrap_or("");
    let _ = writeln!(
        out,
        "< {} {} {}",
        format_version(response.version),
        response.status.as_u16(),
        reason
    );
    for (name, val) in format_headers(&response.headers, redactor) {
        let _ = writeln!(out, "< {name}: {val}");
    }
    let resp_ct = content_type_of(&response.headers);
    let (resp_body, _) = format_body(&response.body, resp_ct, redactor, true);
    if !resp_body.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "{resp_body}");
    }

    // Phase timings
    out.push('\n');
    let t = response.timings;
    let _ = writeln!(
        out,
        "Timings: dns={}  connect={}  tls={}  ttfb={}  total={}  (reused={})",
        format_duration_ms(duration_ms(t.dns)),
        format_duration_ms(duration_ms(t.connect)),
        format_duration_ms(duration_ms(t.tls)),
        format_duration_ms(duration_ms(t.ttfb)),
        format_duration_ms(duration_ms(t.total)),
        response.connection_reused
    );

    // Extracted variables / actions
    if !before_actions.is_empty() || !after_actions.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "Actions:");
        for (phase, action) in before_actions
            .iter()
            .map(|a| ("before-request", a))
            .chain(after_actions.iter().map(|a| ("after-response", a)))
        {
            match &action.value {
                Some(val) => {
                    let display = redactor.redact_var_value(
                        &action.variable,
                        val,
                        vu.is_secret(&action.variable),
                    );
                    let _ = writeln!(out, "  [{phase}] {} = {display}", action.variable);
                }
                None => {
                    let _ = writeln!(out, "  [{phase}] {} = <no match>", action.variable);
                }
            }
        }
    }

    // Assertions
    if !assertions.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "Assertions:");
        for assertion in assertions {
            let tag = if assertion.passed { "PASS" } else { "FAIL" };
            let _ = writeln!(
                out,
                "  [{tag}] {}",
                redactor.redact_text(&assertion.message)
            );
        }
    }

    out
}
