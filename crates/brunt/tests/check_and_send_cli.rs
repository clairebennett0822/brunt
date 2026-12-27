use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use wiremock::matchers::{body_string, header as header_matcher, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct FixtureDir(PathBuf);

impl FixtureDir {
    fn new(prefix: &str) -> Self {
        Self(temp_dir(prefix))
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, rel: &str, content: &str) {
        let full = self.0.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(full, content).unwrap();
    }
}

impl Drop for FixtureDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn create_sample_collection(prefix: &str) -> FixtureDir {
    let dir = FixtureDir::new(prefix);
    dir.write(
        "opencollection.yml",
        r#"opencollection: 1.0.0

info:
  name: Sample API
  version: "1.0.0"

request:
  auth:
    type: bearer
    token: "{{token}}"
  headers:
    - name: X-Override-Me
      value: from-collection
  variables:
    - name: baseUrl
      value: https://api.example.com
    - name: apiVersion
      value: 2
"#,
    );
    dir.write(
        "environments/Staging.yml",
        r#"name: Staging
variables:
  - name: baseUrl
    value: https://staging.example.com
  - name: token
    secret: true
"#,
    );
    dir.write(
        "auth/folder.yml",
        r#"info:
  name: Auth
  type: folder
  seq: 1

request:
  auth:
    type: basic
    username: "{{user}}"
    password: "{{password}}"
  headers:
    - name: X-Override-Me
      value: from-auth-folder
"#,
    );
    dir.write(
        "auth/login.yml",
        r#"info:
  name: Login
  type: http
  seq: 1

http:
  method: POST
  url: "{{baseUrl}}/v{{apiVersion}}/login"
  headers:
    - name: Content-Type
      value: application/json
    - name: X-Override-Me
      value: from-login-request
  body:
    type: json
    data: '{"user": "{{user}}", "password": "{{password}}"}'
  auth: inherit

runtime:
  actions:
    - type: set-variable
      phase: after-response
      selector:
        expression: res.body.token
        method: jsonq
      variable:
        name: token
        scope: runtime
  assertions:
    - expression: res.status
      operator: eq
      value: 200
"#,
    );
    dir.write(
        "orders/folder.yml",
        r#"info:
  name: Orders
  type: folder
  seq: 2

request:
  auth: inherit
  scripts:
    - type: before-request
      code: console.log("orders folder hook");
"#,
    );
    dir.write(
        "orders/list.yml",
        r#"info:
  name: List Orders
  type: http
  seq: 1

http:
  method: GET
  url: "{{baseUrl}}/orders"
  auth: inherit
"#,
    );
    dir.write(
        "admin/folder.yml",
        r#"info:
  name: Admin
  type: folder
  seq: 3

request:
  auth:
    type: oauth2
    flow: client_credentials
"#,
    );
    dir.write(
        "admin/audit.yml",
        r#"info:
  name: Audit Log
  type: http
  seq: 1

http:
  method: GET
  url: "{{baseUrl}}/admin/audit"
  auth: inherit
"#,
    );
    dir.write(
        "health-graphql.yml",
        r#"info:
  name: Health GraphQL
  type: graphql
  seq: 99

graphql:
  method: POST
  url: "{{baseUrl}}/graphql"
"#,
    );
    dir
}

fn temp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "brunt-cli-test-{prefix}-{}-{nanos}-{seq}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn check_subcommand_reports_collection_diagnostics_and_json() {
    let fixture = create_sample_collection("check");
    let bin = env!("CARGO_BIN_EXE_brunt");

    // Full sample collection has unsupported scripts, graphql, and oauth2 -> exit 1.
    let out = Command::new(bin)
        .arg("check")
        .arg(fixture.path())
        .args([
            "--env",
            "staging",
            "--var",
            "user=alice",
            "--var",
            "password=s3cr3t",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("[OK  ] Login"), "{stdout}");
    assert!(stdout.contains("[FAIL] Health GraphQL"), "{stdout}");
    assert!(stdout.contains("[FAIL] Audit Log"), "{stdout}");
    assert!(stdout.contains("folder.yml:10"), "{stdout}");
    assert!(stdout.contains("Summary:"), "{stdout}");

    // JSON mode produces structured summary + per-request diagnostics, separating
    // requests that only need local variables from unsupported requests.
    let json_out = Command::new(bin)
        .args(["check", "--json"])
        .arg(fixture.path())
        .args(["--env", "staging"])
        .output()
        .unwrap();
    assert_eq!(json_out.status.code(), Some(1));
    let parsed: serde_json::Value =
        serde_json::from_slice(&json_out.stdout).expect("valid JSON check output");
    assert_eq!(parsed["ok"], false);
    assert_eq!(parsed["summary"]["missing_variables"], 1);
    assert!(parsed["summary"]["unsupported"].as_u64().unwrap() > 0);
    assert_eq!(
        parsed["available_environments"],
        serde_json::json!(["Staging"])
    );
    assert!(parsed["requests"].is_array());
    assert!(
        parsed["requests"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| { r["name"] == "Login" && r["status"] == "missing_variables" })
    );

    // Text mode distinguishes `[VARS]` from `[FAIL]` and hints at available `--env` values.
    let no_env_out = Command::new(bin)
        .arg("check")
        .arg(fixture.path())
        .output()
        .unwrap();
    assert_eq!(no_env_out.status.code(), Some(1));
    let no_env_stdout = String::from_utf8(no_env_out.stdout).unwrap();
    assert!(no_env_stdout.contains("[VARS] Login"), "{no_env_stdout}");
    assert!(no_env_stdout.contains("1 missing vars"), "{no_env_stdout}");
    assert!(
        no_env_stdout.contains("Try `--env <name>` (available: Staging)"),
        "{no_env_stdout}"
    );

    // Single valid request file with required env + vars -> exit 0.
    let single = Command::new(bin)
        .arg("check")
        .arg(fixture.path().join("auth/login.yml"))
        .args([
            "--env",
            "staging",
            "--var",
            "user=alice",
            "--var",
            "password=s3cr3t",
        ])
        .output()
        .unwrap();
    assert_eq!(
        single.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&single.stderr)
    );
    let single_stdout = String::from_utf8(single.stdout).unwrap();
    assert!(
        single_stdout.contains("1/1 loadable (100.0%)"),
        "{single_stdout}"
    );
}

#[test]
fn check_subcommand_explains_legacy_bru_collections() {
    let dir = temp_dir("legacy-bru");
    fs::write(
        dir.join("bruno.json"),
        r#"{"version":"1","name":"Legacy","type":"collection"}"#,
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_brunt");
    let out = Command::new(bin).arg("check").arg(&dir).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("bruno.json"), "{stderr}");
    assert!(stderr.contains("OpenCollection YAML"), "{stderr}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn check_subcommand_rejects_bundled_and_empty_collections_without_reporting_100_percent() {
    let bin = env!("CARGO_BIN_EXE_brunt");

    // 1. Bundled `opencollection.yml` with inline `items:` -> exit 1, 0.0%, `unsupported_format`.
    let bundled = FixtureDir::new("bundled-cli");
    bundled.write(
        "opencollection.yml",
        r#"opencollection: 1.0.0
info:
  name: Bundled Demo
items:
  - info:
      name: Login
      type: http
    http:
      method: POST
      url: https://api.example.com/login
"#,
    );

    let bundled_json = Command::new(bin)
        .args(["check", "--json"])
        .arg(bundled.path())
        .output()
        .unwrap();
    assert_eq!(bundled_json.status.code(), Some(1));
    let parsed: serde_json::Value =
        serde_json::from_slice(&bundled_json.stdout).expect("valid JSON");
    assert_eq!(parsed["ok"], false);
    assert_eq!(parsed["summary"]["total"], 0);
    assert_eq!(parsed["summary"]["loadable"], 0);
    assert_eq!(parsed["summary"]["loadable_pct"], 0.0);
    assert_eq!(parsed["summary"]["errors"], 1);
    assert_eq!(parsed["summary"]["warnings"], 0);
    assert_eq!(
        parsed["global_diagnostics"][0]["kind"],
        "unsupported_format"
    );
    assert_eq!(parsed["global_diagnostics"][0]["line"], 4);

    let bundled_text = Command::new(bin)
        .arg("check")
        .arg(bundled.path())
        .output()
        .unwrap();
    assert_eq!(bundled_text.status.code(), Some(1));
    let stdout = String::from_utf8(bundled_text.stdout).unwrap();
    assert!(stdout.contains("0/0 loadable (0.0%)"), "{stdout}");
    assert!(stdout.contains("bundled OpenCollection format"), "{stdout}");

    // Passing the bundled `opencollection.yml` file directly also explains the unsupported format.
    let bundled_file = Command::new(bin)
        .arg("check")
        .arg(bundled.path().join("opencollection.yml"))
        .output()
        .unwrap();
    assert_eq!(bundled_file.status.code(), Some(2));
    let stderr = String::from_utf8(bundled_file.stderr).unwrap();
    assert!(stderr.contains("bundled OpenCollection format"), "{stderr}");

    // 2. Empty unbundled collection directory -> exit 1, 0.0%, `empty_collection`.
    let empty = FixtureDir::new("empty-cli");
    empty.write(
        "opencollection.yml",
        "opencollection: 1.0.0\ninfo:\n  name: Empty\nbundled: false\n",
    );
    let empty_json = Command::new(bin)
        .args(["check", "--json"])
        .arg(empty.path())
        .output()
        .unwrap();
    assert_eq!(empty_json.status.code(), Some(1));
    let empty_parsed: serde_json::Value =
        serde_json::from_slice(&empty_json.stdout).expect("valid JSON");
    assert_eq!(empty_parsed["ok"], false);
    assert_eq!(empty_parsed["summary"]["total"], 0);
    assert_eq!(empty_parsed["summary"]["loadable_pct"], 0.0);
    assert_eq!(
        empty_parsed["global_diagnostics"][0]["kind"],
        "empty_collection"
    );
}

#[tokio::test]
async fn send_subcommand_executes_request_redacts_secrets_and_evaluates_assertions() {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/v2/login"))
        .and(header_matcher(
            "authorization",
            "Basic YWxpY2U6c3VwZXItc2VjcmV0LXB3",
        ))
        .and(header_matcher("x-override-me", "from-login-request"))
        .and(body_string(
            r#"{"user": "alice", "password": "super-secret-pw"}"#,
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .insert_header("set-cookie", "sid=cookie-secret-77; HttpOnly")
                .set_body_string(r#"{"token":"tok-secret-999","user":"alice"}"#),
        )
        .mount(&server)
        .await;

    let fixture = create_sample_collection("send");
    let bin = env!("CARGO_BIN_EXE_brunt");
    let login_yml = fixture.path().join("auth/login.yml");

    // Default output redacts Authorization, Set-Cookie, password, token, and extracted token variable.
    let out = Command::new(bin)
        .arg("send")
        .arg(&login_yml)
        .args([
            "--env",
            "staging",
            "--var",
            &format!("baseUrl={}", server.uri()),
            "--var",
            "user=alice",
            "--var",
            "password=super-secret-pw",
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    for secret in [
        "super-secret-pw",
        "YWxpY2U6c3VwZXItc2VjcmV0LXB3",
        "tok-secret-999",
        "cookie-secret-77",
    ] {
        assert!(
            !stdout.contains(secret),
            "secret `{secret}` leaked:\n{stdout}"
        );
    }
    assert!(stdout.contains("> POST"), "{stdout}");
    assert!(stdout.contains("> authorization: [REDACTED]"), "{stdout}");
    assert!(stdout.contains("< HTTP/1.1 200 OK"), "{stdout}");
    assert!(stdout.contains("< set-cookie: [REDACTED]"), "{stdout}");
    assert!(stdout.contains("Timings: dns="), "{stdout}");
    assert!(
        stdout.contains("[after-response] token = [REDACTED]"),
        "{stdout}"
    );
    assert!(stdout.contains("[PASS] res.status eq 200"), "{stdout}");

    // `--show-secrets` reveals secrets when explicitly requested.
    let unredacted = Command::new(bin)
        .arg("send")
        .arg(&login_yml)
        .args([
            "--env",
            "staging",
            "--show-secrets",
            "--var",
            &format!("baseUrl={}", server.uri()),
            "--var",
            "user=alice",
            "--var",
            "password=super-secret-pw",
        ])
        .output()
        .unwrap();
    assert_eq!(unredacted.status.code(), Some(0));
    let unredacted_stdout = String::from_utf8(unredacted.stdout).unwrap();
    assert!(
        unredacted_stdout.contains("super-secret-pw"),
        "{unredacted_stdout}"
    );
    assert!(
        unredacted_stdout.contains("tok-secret-999"),
        "{unredacted_stdout}"
    );

    // `--json` output is valid JSON and redacted by default.
    let json_out = Command::new(bin)
        .args(["send", "--json"])
        .arg(&login_yml)
        .args([
            "--env",
            "staging",
            "--var",
            &format!("baseUrl={}", server.uri()),
            "--var",
            "user=alice",
            "--var",
            "password=super-secret-pw",
        ])
        .output()
        .unwrap();
    assert_eq!(json_out.status.code(), Some(0));
    let json_str = String::from_utf8(json_out.stdout).unwrap();
    assert!(!json_str.contains("super-secret-pw"), "{json_str}");
    assert!(!json_str.contains("tok-secret-999"), "{json_str}");
    let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
    assert_eq!(parsed["redacted"], true);
    assert_eq!(parsed["response"]["status"], 200);
    assert_eq!(parsed["assertions"][0]["passed"], true);
}

#[tokio::test]
async fn send_subcommand_supports_direct_url_curl_and_assertion_failures() {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/echo"))
        .and(header_matcher("x-mode", "quick"))
        .and(body_string(r#"{"ping":true}"#))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_string(r#"{"pong":true}"#),
        )
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/fail"))
        .respond_with(ResponseTemplate::new(500).set_body_string(r#"{"ok":false}"#))
        .mount(&server)
        .await;

    let bin = env!("CARGO_BIN_EXE_brunt");

    // Direct URL quick mode (including repeated `-H` flags preserved in order).
    let direct = Command::new(bin)
        .arg("send")
        .arg(format!("{}/echo", server.uri()))
        .args([
            "-H",
            "X-Mode: quick",
            "-H",
            "Cache-Control: no-cache",
            "-H",
            "Cache-Control: no-store",
            "-d",
            r#"{"ping":true}"#,
        ])
        .output()
        .unwrap();
    assert_eq!(
        direct.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&direct.stderr)
    );
    let direct_stdout = String::from_utf8(direct.stdout).unwrap();
    assert!(
        direct_stdout.contains("> cache-control: no-cache"),
        "{direct_stdout}"
    );
    assert!(
        direct_stdout.contains("> cache-control: no-store"),
        "{direct_stdout}"
    );
    assert!(direct_stdout.contains("\"pong\": true"), "{direct_stdout}");

    // `--curl` mode.
    let curl_cmd = format!(
        "curl -X POST '{}/echo' -H 'X-Mode: quick' -H 'Authorization: Bearer curl-secret' -d '{{\"ping\":true}}'",
        server.uri()
    );
    let curl_out = Command::new(bin)
        .args(["send", "--curl", &curl_cmd])
        .output()
        .unwrap();
    assert_eq!(curl_out.status.code(), Some(0));
    let curl_stdout = String::from_utf8(curl_out.stdout).unwrap();
    assert!(!curl_stdout.contains("curl-secret"), "{curl_stdout}");
    assert!(curl_stdout.contains("\"pong\": true"), "{curl_stdout}");

    // Failed declarative assertion exits 1.
    let dir = temp_dir("assert-fail");
    let req_path = dir.join("fail.yml");
    fs::write(
        &req_path,
        format!(
            "info:\n  name: Expect 200\n  type: http\nhttp:\n  method: GET\n  url: {}/fail\nruntime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: 200\n",
            server.uri()
        ),
    )
    .unwrap();
    let failed = Command::new(bin)
        .arg("send")
        .arg(&req_path)
        .output()
        .unwrap();
    assert_eq!(failed.status.code(), Some(1));
    let failed_stdout = String::from_utf8(failed.stdout).unwrap();
    assert!(failed_stdout.contains("[FAIL]"), "{failed_stdout}");

    let _ = fs::remove_dir_all(&dir);
}
