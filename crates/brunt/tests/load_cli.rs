use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use brunt_report::{LoadModelReport, LoadReport};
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
async fn mistakes_are_reported_before_anything_is_sent() {
    let (server, dir) = shop().await;
    let uri = server.uri();
    let url = &*uri;
    let cases: [(&[&str], &str); 8] = [
        (&[], "required"),
        (&["missing.yml"], "`missing.yml` does not exist"),
        (&["https://example.com"], "--allow-host example.com"),
        (&[url, "--fail-if", "p99 > +5%"], "needs `--baseline`"),
        (&[url, "--fail-if", "p99"], "invalid threshold"),
        (&[url, "--baseline", "none.json"], "none.json"),
        (&[url, "-c", "0"], "at least one virtual user"),
        (&[url, "--scenario", "checkout"], "collection directory"),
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
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    while server.received_requests().await.unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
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
