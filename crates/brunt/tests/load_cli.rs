use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use brunt_report::{ErrorCategory, LoadModelReport, LoadReport};
use wiremock::matchers::{body_string, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let name = format!("brunt-load-test-{}-{id}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, name: &str, content: &str) -> PathBuf {
        let file = self.0.join(name);
        fs::write(&file, content).unwrap();
        file
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn brunt() -> Command {
    Command::new(env!("CARGO_BIN_EXE_brunt"))
}

fn load(dir: &Path, args: &[&str]) -> Output {
    let mut command = brunt();
    command.arg("load").args(args).current_dir(dir);
    command.output().unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

fn report(output: &Output) -> LoadReport {
    LoadReport::from_json_str(&stdout(output)).unwrap_or_else(|err| panic!("{err}: {output:?}"))
}

/// Shop where `/orders` needs the token from `/login`.
async fn shop() -> (MockServer, TempDir) {
    let server = MockServer::start().await;
    Mock::given(path("/login"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"token":"t1"}"#))
        .mount(&server)
        .await;
    Mock::given(path("/orders"))
        .and(header("x-token", "t1"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let dir = TempDir::new();
    dir.write(
        "opencollection.yml",
        "opencollection: 1.0.0\ninfo:\n  name: Shop\n",
    );
    let login = r#"
info: { name: Login, type: http }
http: { method: POST, url: "{{base}}/login" }
runtime:
  actions:
    - type: set-variable
      phase: after-response
      selector: { expression: res.body.token, method: jsonq }
      variable: { name: token, scope: runtime }
"#;
    dir.write("login.yml", login);
    let orders = r#"
info: { name: Orders, type: http }
http:
  method: GET
  url: "{{base}}/orders"
  headers: [{ name: x-token, value: "{{token}}" }]
"#;
    dir.write("orders.yml", orders);
    let scenarios = r#"
scenarios:
  checkout:
    setup: [login.yml]
    steps: [orders.yml]
    load: { vus: 3, duration: 200ms }
    fail_if: ["error_rate > 1%", "p99 > +900%"]
"#;
    dir.write("brunt.yml", scenarios);
    (server, dir)
}

#[tokio::test]
async fn runs_a_scenario_and_compares_it_with_a_baseline() {
    let (server, dir) = shop().await;
    let base = format!("base={}", server.uri());
    let common = ["--scenario", "checkout", "--var", &base];

    let first = load(&dir.0, &[&common[..], &["--json"]].concat());
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    // The first baseline cannot be compared with anything yet.
    assert!(stderr(&first).contains("`p99 > +900%` of the scenario is not checked"));
    assert!(stderr(&first).contains("[PASS] error_rate > 1%"));
    let saved = report(&first);
    let vus = 3;
    assert_eq!(
        saved.config.load_model,
        LoadModelReport::FixedConcurrency { vus }
    );
    assert_eq!(saved.config.elapsed_ms, 200);
    assert!(saved.summary.requests.ok > 0 && saved.timestamp.is_some());
    assert_eq!(saved.steps.len(), 1);
    assert_eq!(saved.steps[0].name, "Orders");

    dir.write("main.json", &stdout(&first));
    let options = ["-c", "2", "--baseline", "main.json", "--fail-if", "rps > 0"];
    let second = load(&dir.0, &[&common[..], &options].concat());
    assert_eq!(second.status.code(), Some(1), "{second:?}");
    let text = stdout(&second);
    for expected in [
        "2 VUs (fixed concurrency)",
        "Comparison: ",
        "[FAIL] rps > 0",
        "p99 > +900%",
    ] {
        assert!(text.contains(expected), "no {expected} in {text}");
    }
}

#[tokio::test]
async fn loads_urls_curl_commands_and_directories() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(body_string("a=1"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let dir = TempDir::new();
    dir.write("opencollection.yml", "opencollection: 1.0.0\n");
    for name in ["a", "b"] {
        let request = format!(
            "info: {{ name: {name}, type: http }}\nhttp: {{ method: GET, url: '{}' }}\n",
            server.uri()
        );
        dir.write(&format!("{name}.yml"), &request);
    }
    let curl = format!("curl {} -d a=1", server.uri());
    for (target, steps) in [(&*server.uri(), 1), (&curl, 1), (".", 2), ("a.yml", 1)] {
        let args = [target, "--rate", "50", "-d", "100ms", "--json"];
        let output = load(&dir.0, &args);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let report = report(&output);
        assert_eq!(report.steps.len(), steps, "{target}");
        let requests = report.summary.requests;
        assert!(requests.ok > 0 && requests.failed == 0, "{target}");
        assert!(matches!(
            report.config.load_model,
            LoadModelReport::FixedRate {
                rps: 50,
                max_vus: 100,
                ..
            }
        ));
    }
}

#[tokio::test]
async fn secrets_of_inline_requests_are_not_reported() {
    let server = MockServer::start().await;
    // Fails, so that the report also has samples.
    Mock::given(path("/v1"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let address = server.address();
    let url = format!("http://{address}/v1?page=2&api_key=hidden1&token=hidden2");
    let curl = format!(
        "curl\n -H 'Authorization: Bearer hidden3' -H 'Cookie: sid=hidden4' \\\n \
         -d '{{\"password\":\"hidden5\"}}' '{url}'"
    );
    let basic = format!("curl -u bob:hidden6 http://{address}/v1");
    let dir = TempDir::new();
    let shown = format!("http://{address}/v1?page=2&api_key=[REDACTED]&token=[REDACTED]");
    for (target, name) in [
        (&url, format!("GET {shown}")),
        (&curl, format!("POST {shown}")),
        (&basic, format!("GET http://{address}/v1")),
    ] {
        for format in [&["--json"][..], &[]] {
            let args = [&[target, "-c", "1", "-d", "50ms"], format].concat();
            let output = load(&dir.0, &args);
            assert_eq!(output.status.code(), Some(0), "{output:?}");
            let text = stdout(&output) + &stderr(&output);
            assert!(!text.contains("hidden"), "{text}");
            assert!(text.contains(&name), "no {name} in {text}");
            if !format.is_empty() {
                let report = report(&output);
                assert_eq!(report.config.target, name);
                assert_eq!(report.steps[0].name, name);
                assert!(!report.failure_samples.is_empty());
            }
        }
    }
    // These cannot be sent, and the message quotes them.
    for invalid in [
        "http://alice:hidden@localhost/",
        "curl 'http://[/?token=hidden'",
    ] {
        let output = load(&dir.0, &[invalid]);
        assert_eq!(output.status.code(), Some(2));
        assert!(!stderr(&output).contains("hidden"), "{output:?}");
    }
}

#[tokio::test]
async fn a_rate_does_not_inherit_users_meant_for_fixed_concurrency() {
    let (server, dir) = shop().await;
    let base = format!("base={}", server.uri());
    let common = ["--scenario", "checkout", "--var", &base, "--json"];
    let max_vus = |options: &[&str]| {
        let output = load(&dir.0, &[&common, options].concat());
        match report(&output).config.load_model {
            LoadModelReport::FixedRate { max_vus, .. } => max_vus,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(max_vus(&["--rate", "50"]), 100);
    assert_eq!(max_vus(&["--rate", "50", "-c", "7"]), 7);
    let file = dir.0.join("brunt.yml");
    let config = fs::read_to_string(&file).unwrap();
    fs::write(&file, config.replace("vus: 3", "vus: 3, rate: 20")).unwrap();
    assert_eq!(max_vus(&["--rate", "50"]), 3);
}

#[tokio::test]
async fn output_writes_json_report_while_keeping_text_stdout() {
    let (server, dir) = shop().await;
    let base = format!("base={}", server.uri());
    let report_path = dir.0.join("baseline.json");
    let first = load(
        &dir.0,
        &[
            "--scenario",
            "checkout",
            "--var",
            &base,
            "-o",
            report_path.to_str().unwrap(),
        ],
    );
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    let text = stdout(&first);
    assert!(text.contains("3 VUs (fixed concurrency)"), "{text}");
    assert!(text.contains("Orders"), "{text}");

    let saved = LoadReport::read_json_file(&report_path).unwrap();
    assert!(saved.summary.requests.ok > 0);
    assert_eq!(saved.steps.len(), 1);
    assert_eq!(saved.steps[0].name, "Orders");

    // Updating a baseline in place (--baseline and --output pointing to the same file)
    // works even when a threshold fails with exit code 1.
    let second = load(
        &dir.0,
        &[
            "--scenario",
            "checkout",
            "--var",
            &base,
            "-c",
            "2",
            "--baseline",
            report_path.to_str().unwrap(),
            "--output",
            report_path.to_str().unwrap(),
            "--fail-if",
            "rps > 0",
        ],
    );
    assert_eq!(second.status.code(), Some(1), "{second:?}");
    assert!(stdout(&second).contains("Comparison: "));
    let updated = LoadReport::read_json_file(&report_path).unwrap();
    assert_eq!(
        updated.config.load_model,
        LoadModelReport::FixedConcurrency { vus: 2 }
    );
}

#[tokio::test]
async fn transport_co_and_show_secrets_flags_apply_overrides() {
    let server = MockServer::start().await;
    Mock::given(path("/slow"))
        .respond_with(ResponseTemplate::new(200).set_delay(std::time::Duration::from_millis(250)))
        .mount(&server)
        .await;
    Mock::given(path("/redirect"))
        .respond_with(ResponseTemplate::new(302).insert_header("Location", "/final"))
        .mount(&server)
        .await;
    Mock::given(path("/final"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    Mock::given(path("/fail"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;

    let dir = TempDir::new();
    // YAML specifies a generous 5s timeout, which CLI `--timeout 40ms` must override.
    let slow_req = format!(
        "info: {{ name: Slow, type: http }}\nhttp: {{ method: GET, url: '{}/slow' }}\nsettings: {{ timeout: 5000 }}\n",
        server.uri()
    );
    dir.write("slow.yml", &slow_req);
    let timeout_out = load(
        &dir.0,
        &[
            "slow.yml",
            "-c",
            "1",
            "-d",
            "120ms",
            "--timeout",
            "40ms",
            "--http1",
            "--json",
        ],
    );
    assert_eq!(timeout_out.status.code(), Some(0), "{timeout_out:?}");
    let timeout_report = report(&timeout_out);
    assert_eq!(timeout_report.summary.requests.ok, 0);
    assert!(
        timeout_report
            .summary
            .errors
            .get(&ErrorCategory::Timeout)
            .copied()
            .unwrap_or(0)
            > 0,
        "{:?}",
        timeout_report.summary.errors
    );

    // `--max-redirects 0` returns 302 directly without following to `/final` (which returns 500).
    let redirect_req = format!(
        "info: {{ name: Redirect, type: http }}\nhttp: {{ method: GET, url: '{}/redirect' }}\nsettings: {{ followRedirects: true, maxRedirects: 5 }}\n",
        server.uri()
    );
    dir.write("redirect.yml", &redirect_req);
    let no_redir = load(
        &dir.0,
        &[
            "redirect.yml",
            "-c",
            "1",
            "-d",
            "80ms",
            "--max-redirects",
            "0",
            "--rate",
            "50",
            "--no-coordinated-omission",
            "--json",
        ],
    );
    assert_eq!(no_redir.status.code(), Some(0), "{no_redir:?}");
    let no_redir_report = report(&no_redir);
    assert!(no_redir_report.summary.requests.ok > 0);
    assert_eq!(no_redir_report.summary.requests.failed, 0);
    assert_eq!(
        no_redir_report.config.load_model,
        LoadModelReport::FixedRate {
            rps: 50,
            max_vus: 1,
            coordinated_omission_corrected: false,
        }
    );

    // `--show-secrets` opts out of redaction for both inline target URLs and failure samples.
    let curl = format!(
        "curl -H 'Authorization: Bearer visible-token' '{}/fail?api_key=visible-key'",
        server.uri()
    );
    let unredacted = load(
        &dir.0,
        &[&curl, "-c", "1", "-d", "60ms", "--show-secrets", "--json"],
    );
    assert_eq!(unredacted.status.code(), Some(0), "{unredacted:?}");
    let unredacted_report = report(&unredacted);
    assert!(
        unredacted_report.config.target.contains("visible-key"),
        "{}",
        unredacted_report.config.target
    );
    assert!(
        unredacted_report.failure_samples.iter().any(|s| s
            .request
            .headers
            .iter()
            .any(|(_, v)| v.contains("visible-token"))),
        "{:?}",
        unredacted_report.failure_samples
    );
}

#[tokio::test]
async fn mistakes_are_reported_before_anything_is_sent() {
    let (server, dir) = shop().await;
    let uri = server.uri();
    let url = &*uri;
    let dir_path = dir.0.to_str().unwrap();
    let missing_out = dir.0.join("no-such-dir").join("report.json");
    let missing_out = missing_out.to_str().unwrap();
    let cases: [(&[&str], &str); 13] = [
        (&[], "required"),
        (&["missing.yml"], "`missing.yml` does not exist"),
        (&["https://example.com"], "--allow-host example.com"),
        (&[url, "--fail-if", "p99 > +5%"], "needs `--baseline`"),
        (&[url, "--fail-if", "p99"], "invalid threshold"),
        (&[url, "--baseline", "none.json"], "none.json"),
        (&[url, "-c", "0"], "at least one virtual user"),
        (&[url, "--scenario", "checkout"], "collection directory"),
        (&[url, "--output", dir_path], "is a directory"),
        (&[url, "--output", missing_out], "parent directory"),
        (
            &[url, "--timeout", "0s"],
            "`--timeout` must be greater than zero",
        ),
        (
            &[url, "--connect-timeout", "0s"],
            "`--connect-timeout` must be greater than zero",
        ),
        (&[url, "--http1", "--http2"], "--http1"),
    ];
    for (args, expected) in cases {
        let output = load(&dir.0, args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        let message = stderr(&output);
        assert!(message.contains(expected), "{args:?}: {message}");
        assert!(output.stdout.is_empty());
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn an_interrupt_ends_the_test_with_a_report() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let child = brunt()
        .args(["load", &server.uri(), "-d", "1h", "--json"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    while server.received_requests().await.unwrap().is_empty() {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let killed = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status();
    assert!(killed.unwrap().success());
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let report = report(&output);
    assert!(report.summary.requests.ok > 0);
    let warning = "the test was stopped before its configured end".to_owned();
    assert!(report.warnings.contains(&warning));
}
