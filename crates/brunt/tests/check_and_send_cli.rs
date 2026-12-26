use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use wiremock::matchers::{body_string, header as header_matcher, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn ecommerce_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../brunt-collection/tests/fixtures/ecommerce")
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
    let bin = env!("CARGO_BIN_EXE_brunt");

    // Full ecommerce fixture has unsupported scripts, graphql, oauth2, and missing vars -> exit 1.
    let out = Command::new(bin)
        .arg("check")
        .arg(ecommerce_root())
        .args([
            "--env",
            "staging",
            "--var",
            "user=alice",
            "--var",
            "password=s3cr3t",
            "--var",
            "apiKey=key-123",
            "--var",
            "queryKey=qkey-456",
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

    // JSON mode produces structured summary + per-request diagnostics.
    let json_out = Command::new(bin)
        .args(["check", "--json"])
        .arg(ecommerce_root())
        .args(["--env", "staging"])
        .output()
        .unwrap();
    assert_eq!(json_out.status.code(), Some(1));
    let parsed: serde_json::Value =
        serde_json::from_slice(&json_out.stdout).expect("valid JSON check output");
    assert_eq!(parsed["ok"], false);
    assert!(parsed["summary"]["unsupported"].as_u64().unwrap() > 0);
    assert!(parsed["requests"].is_array());

    // Single valid request file with required env + vars -> exit 0.
    let single = Command::new(bin)
        .arg("check")
        .arg(ecommerce_root().join("auth/login.yml"))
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

    let bin = env!("CARGO_BIN_EXE_brunt");
    let login_yml = ecommerce_root().join("auth/login.yml");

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
