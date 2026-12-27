//! Integration tests covering pre-flight `brunt check` diagnostics,
//! variable precedence, three-tier script support, request materialization,
//! scenario compilation, and end-to-end execution over `brunt-http`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use brunt_collection::{
    Environment, HttpMethod, KeyValue, MultipartField, MultipartValue, RequestBody, RequestSpec,
    Variable, load_collection, load_request_file, parse_curl, parse_request_yaml,
};
use brunt_http::{Client, ClientConfig, Method, StatusCode, header};
use brunt_plan::{
    DiagnosticKind, PlanError, PlanOptions, RequestStatus, check_collection, check_loaded_request,
    check_request, compile_collection, compile_loaded_request, compile_request, compile_scenario,
};
use wiremock::matchers::{body_string, header as header_matcher, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

static NEXT_FIXTURE_ID: AtomicU64 = AtomicU64::new(0);

struct FixtureDir(PathBuf);

impl FixtureDir {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = NEXT_FIXTURE_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "brunt-plan-test-{prefix}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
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

fn create_ecommerce_fixture(prefix: &str) -> FixtureDir {
    let dir = FixtureDir::new(prefix);
    dir.write(
        "opencollection.yml",
        r#"opencollection: 1.0.0

info:
  name: E-Commerce API
  version: "1.2.0"

request:
  auth:
    type: bearer
    token: "{{token}}"
  headers:
    - name: X-Client
      value: brunt-suite
    - name: X-Override-Me
      value: from-collection
  variables:
    - name: baseUrl
      value: https://api.example.com
    - name: apiVersion
      value: 2

bundled: false
"#,
    );
    dir.write(
        "brunt.yml",
        r#"allow_hosts:
  - staging.example.com

scenarios:
  checkout:
    env: staging
    setup:
      - auth/login.yml
    steps:
      - orders/list.yml
"#,
    );
    dir.write(
        "environments/Staging.yml",
        r#"name: Staging
customEnvMeta: keep-warning
variables:
  - name: baseUrl
    value: https://staging.example.com
  - name: port
    value: 8443
  - name: token
    secret: true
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
    - name: X-Disabled
      value: skipped
      disabled: true
  body:
    type: json
    data: '{"user": "{{user}}", "password": "{{password}}"}'
  auth: inherit
  experimentalFlag: true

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

settings:
  encodeUrl: true
  timeout: 0
  followRedirects: true
  maxRedirects: 5
  forwardAuthorizationHeader: false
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
  url: "{{baseUrl}}/v{{apiVersion}}/tenants/:tenantId/orders"
  params:
    - name: limit
      value: 25
      type: query
    - name: tenantId
      value: acme
      type: path
  auth: inherit

settings:
  timeout: 3000
"#,
    );
    dir.write(
        "orders/upload.yml",
        r#"info:
  name: Upload Receipt
  type: http
  seq: 3

http:
  method: POST
  url: "{{baseUrl}}/orders/receipt"
  auth:
    type: apikey
    key: api_key
    value: "{{queryKey}}"
    placement: query
  body:
    type: multipart-form
    data:
      - name: note
        type: text
        value: invoice
      - name: receipt
        type: file
        value:
          - /tmp/receipt.pdf

runtime:
  scripts:
    - type: before-request
      code: console.log("before");
    - type: after-response
      code: bru.setVar("receiptId", res.body.id);
"#,
    );
    dir.write(
        "orders/nested/folder.yml",
        r#"info:
  name: Nested
  type: folder
  seq: 5
"#,
    );
    dir.write(
        "orders/nested/detail.yml",
        r#"info:
  name: Order Detail
  type: http
  seq: 1

http:
  method: GET
  url: "{{baseUrl}}/orders/{{orderId}}"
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
    credentials:
      placement: basic_auth_header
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
    dir
}

#[test]
fn check_collection_classifies_loadable_vs_unsupported_with_exact_lines() {
    let fixture = create_ecommerce_fixture("check-collection");
    let collection = load_collection(fixture.path()).expect("fixture collection should load");
    let options = PlanOptions::default()
        .with_env("staging")
        .with_var("user", "alice")
        .with_var("password", "s3cr3t")
        .with_var("apiKey", "key-123")
        .with_var("queryKey", "qkey-456");

    let report = check_collection(&collection, &options);
    assert!(!report.is_ok());

    // Parse warnings from YAML are surfaced as non-fatal global warnings.
    assert_eq!(
        report
            .global_diagnostics
            .iter()
            .filter(|d| d.kind == DiagnosticKind::ParseWarning)
            .count(),
        2
    );

    let find = |name: &str| {
        report
            .requests
            .iter()
            .find(|r| r.name == name)
            .unwrap_or_else(|| panic!("missing check entry for `{name}`"))
    };

    // 1. Login: loadable (declares `set-variable` for `token` with `Staging` env + `--var` creds).
    assert_eq!(find("Login").status, RequestStatus::Loadable);

    // 2. Health GraphQL: unsupported non-HTTP request with exact line 3.
    let graphql = find("Health GraphQL");
    assert_eq!(graphql.status, RequestStatus::Unsupported);
    assert_eq!(
        graphql.diagnostics[0].kind,
        DiagnosticKind::UnsupportedRequestType
    );
    assert_eq!(graphql.diagnostics[0].line, Some(3));
    assert!(graphql.diagnostics[0].file.ends_with("health-graphql.yml"));

    // 3. List Orders: inherits `console.log` from `orders/folder.yml:10` -> fails fast with exact source file & line.
    let list = find("List Orders");
    assert_eq!(list.status, RequestStatus::Unsupported);
    assert!(list.diagnostics.iter().any(|d| {
        d.kind == DiagnosticKind::UnsupportedScript
            && d.line == Some(10)
            && d.file.ends_with("folder.yml")
    }));

    // 4. Upload Receipt: lowers `bru.setVar("receiptId", res.body.id)` (line 30) while failing on
    //    `console.log("before")` (line 28) AND `orders/folder.yml:10`.
    let upload = find("Upload Receipt");
    assert_eq!(upload.status, RequestStatus::Unsupported);
    assert_eq!(upload.lowered_scripts, 1);
    assert!(upload.diagnostics.iter().any(|d| {
        d.kind == DiagnosticKind::UnsupportedScript
            && d.line == Some(28)
            && d.file.ends_with("upload.yml")
    }));

    // 5. Order Detail: missing `{{orderId}}` reported with exact line 8 in `detail.yml`.
    let detail = find("Order Detail");
    assert_eq!(detail.status, RequestStatus::Unsupported);
    assert!(detail.diagnostics.iter().any(|d| {
        d.kind == DiagnosticKind::MissingVariable
            && d.line == Some(8)
            && d.file.ends_with("detail.yml")
            && d.message.contains("orderId")
    }));

    // 6. Audit Log: inherits unsupported `oauth2` from `admin/folder.yml:8`.
    let audit = find("Audit Log");
    assert_eq!(audit.status, RequestStatus::Unsupported);
    assert!(audit.diagnostics.iter().any(|d| {
        d.kind == DiagnosticKind::UnsupportedAuth
            && d.line == Some(8)
            && d.file.ends_with("folder.yml")
            && d.message.contains("oauth2")
    }));
}

#[test]
fn reports_missing_secret_variables_and_unknown_environments() {
    let fixture = create_ecommerce_fixture("missing-secret");
    // Loading `orders/list.yml` standalone with `Staging` env (where `token` is `secret: true` with no value).
    let loaded = load_request_file(fixture.path().join("orders/list.yml")).unwrap();
    let report = check_loaded_request(&loaded, &PlanOptions::default().with_env("staging"));
    assert!(!report.is_ok());
    assert!(report.errors().iter().any(|d| {
        d.kind == DiagnosticKind::MissingSecretVariable && d.message.contains("token")
    }));

    // Unknown environment fails fast with available environments listed.
    let bad_env = check_loaded_request(&loaded, &PlanOptions::default().with_env("production"));
    assert!(!bad_env.is_ok());
    let env_err = bad_env.errors()[0];
    assert_eq!(env_err.kind, DiagnosticKind::UnknownEnvironment);
    assert!(env_err.message.contains("Staging"));
}

#[test]
fn enforces_variable_precedence_and_process_env_resolution() {
    let yaml = r#"
info:
  name: Precedence
  type: http
http:
  method: GET
  url: "{{baseUrl}}/items/{{itemId}}"
  headers:
    - name: X-Source
      value: "{{source}}"
    - name: X-Env-Secret
      value: "{{process.env.BRUNT_TEST_TOKEN}}"
    - name: Cache-Control
      value: no-cache
    - name: Cache-Control
      value: no-store
runtime:
  variables:
    - name: source
      value: from-request
    - name: itemId
      value: req-42
"#;
    let (mut spec, _) = parse_request_yaml(yaml, Some(Path::new("prec.yml"))).unwrap();
    spec.inherited_variables = vec![
        Variable {
            name: "baseUrl".to_owned(),
            value: Some("https://collection.example.com".to_owned()),
            secret: false,
            disabled: false,
        },
        Variable {
            name: "source".to_owned(),
            value: Some("from-collection".to_owned()),
            secret: false,
            disabled: false,
        },
    ];
    let env = Environment {
        name: "Staging".to_owned(),
        path: None,
        variables: vec![
            Variable {
                name: "baseUrl".to_owned(),
                value: Some("https://env.example.com".to_owned()),
                secret: false,
                disabled: false,
            },
            Variable {
                name: "source".to_owned(),
                value: Some("from-env".to_owned()),
                secret: false,
                disabled: false,
            },
        ],
    };

    let options = PlanOptions {
        env_name: Some("Staging".to_owned()),
        vars: BTreeMap::from([("itemId".to_owned(), "cli-99".to_owned())]),
        process_env: BTreeMap::from([("BRUNT_TEST_TOKEN".to_owned(), "proc-secret".to_owned())]),
        allow_os_env: false,
    };

    let plan = compile_request(&spec, Some(&env), &options).expect("plan should compile");
    let vu = plan.new_vu_state();
    let req = plan.steps[0].render(&vu).expect("request should render");

    // Environment overrides collection (`baseUrl`), request overrides env (`source`), CLI overrides request (`itemId`).
    assert_eq!(req.url().as_str(), "https://env.example.com/items/cli-99");
    assert_eq!(req.headers["x-source"], "from-request");
    assert_eq!(req.headers["x-env-secret"], "proc-secret");

    // Same-scope repeated headers are preserved on `HttpRequest.headers`.
    let cc: Vec<&str> = req
        .headers
        .get_all("cache-control")
        .iter()
        .map(|v| v.to_str().unwrap())
        .collect();
    assert_eq!(cc, vec!["no-cache", "no-store"]);
}

#[test]
fn compiles_login_request_with_basic_auth_settings_and_curl_inputs() {
    let fixture = create_ecommerce_fixture("compile-login");
    let loaded = load_request_file(fixture.path().join("auth/login.yml")).unwrap();
    let options = PlanOptions::default()
        .with_env("staging")
        .with_var("user", "alice")
        .with_var("password", "s3cr3t");

    let plan = compile_loaded_request(&loaded, &options).expect("login should compile");
    assert_eq!(plan.allow_hosts, vec!["staging.example.com"]);
    assert_eq!(plan.target_hosts(), vec!["staging.example.com"]);

    let vu = plan.new_vu_state();
    let req = plan.steps[0].render(&vu).unwrap();
    assert_eq!(req.method, Method::POST);
    assert_eq!(req.url().as_str(), "https://staging.example.com/v2/login");
    assert_eq!(req.headers[header::AUTHORIZATION], "Basic YWxpY2U6czNjcjN0");
    assert_eq!(req.headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(req.headers["x-override-me"], "from-login-request");
    assert_eq!(req.timeout, None);
    assert_eq!(req.max_redirects, Some(5));
    assert_eq!(
        std::str::from_utf8(&req.body).unwrap(),
        r#"{"user": "alice", "password": "s3cr3t"}"#
    );

    // Also verify `parse_curl` -> `compile_request` -> `HttpRequest` encoding for `--data-urlencode`.
    let curl = parse_curl(
        r#"curl --data-urlencode "msg=hello world" -d "a=1" -b "s=1" -b "t=2" --max-time 1.5 https://api.example.com/submit"#,
    )
    .unwrap();
    let curl_plan = compile_request(&curl.request, None, &PlanOptions::default()).unwrap();
    let curl_req = curl_plan.steps[0]
        .render(&curl_plan.new_vu_state())
        .unwrap();
    assert_eq!(
        curl_req.headers[header::CONTENT_TYPE],
        "application/x-www-form-urlencoded"
    );
    assert_eq!(curl_req.headers[header::COOKIE], "s=1; t=2");
    assert_eq!(curl_req.timeout, Some(Duration::from_millis(1500)));
    assert_eq!(
        std::str::from_utf8(&curl_req.body).unwrap(),
        "msg=hello+world&a=1"
    );
}

#[test]
fn materializes_multipart_file_upload_and_path_params() {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let file_path = std::env::temp_dir().join(format!(
        "brunt_plan_upload_{}_{}.txt",
        std::process::id(),
        unique
    ));
    std::fs::write(&file_path, b"receipt-bytes").unwrap();

    let mut spec = RequestSpec::new(
        "Upload",
        HttpMethod::Post,
        "https://api.example.com:8443/tenants/:tenantId/files",
    );
    spec.params = vec![
        brunt_collection::Param {
            name: "tenantId".to_owned(),
            value: "acme corp".to_owned(),
            kind: brunt_collection::ParamKind::Path,
            disabled: false,
        },
        brunt_collection::Param {
            name: "dryRun".to_owned(),
            value: "true".to_owned(),
            kind: brunt_collection::ParamKind::Query,
            disabled: false,
        },
    ];
    spec.body = RequestBody::MultipartForm(vec![
        MultipartField {
            name: "label".to_owned(),
            value: MultipartValue::Text("{{label}}".to_owned()),
            disabled: false,
        },
        MultipartField {
            name: "file".to_owned(),
            value: MultipartValue::Files(vec![file_path.display().to_string()]),
            disabled: false,
        },
    ]);
    spec.settings.follow_redirects = Some(false);

    let plan = compile_request(
        &spec,
        None,
        &PlanOptions::default().with_var("label", "invoice-1"),
    )
    .unwrap();
    let req = plan.steps[0].render(&plan.new_vu_state()).unwrap();
    let _ = std::fs::remove_file(&file_path);

    // Port `:8443` untouched, `:tenantId` substituted & encoded, query param appended.
    assert_eq!(
        req.url().as_str(),
        "https://api.example.com:8443/tenants/acme%20corp/files?dryRun=true"
    );
    // `followRedirects: false` maps to `max_redirects: Some(0)`.
    assert_eq!(req.max_redirects, Some(0));

    let ct = req.headers[header::CONTENT_TYPE].to_str().unwrap();
    assert!(ct.starts_with("multipart/form-data; boundary="), "{ct}");
    let body_str = std::str::from_utf8(&req.body).unwrap();
    assert!(body_str.contains("name=\"label\"\r\n\r\ninvoice-1\r\n"));
    assert!(body_str.contains("receipt-bytes"));
}

#[tokio::test]
async fn executes_multistep_scenario_over_brunt_http_with_per_vu_isolation() {
    let server = MockServer::start().await;

    // Login issues distinct tokens for VU 1 (alice) and VU 2 (bob).
    Mock::given(method("POST"))
        .and(path("/v1/login"))
        .and(body_string(r#"{"user":"alice"}"#))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("x-session-id", "sess-alice")
                .set_body_string(r#"{"token":"tok-alice","user":{"id":101}}"#),
        )
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/v1/login"))
        .and(body_string(r#"{"user":"bob"}"#))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("x-session-id", "sess-bob")
                .set_body_string(r#"{"token":"tok-bob","user":{"id":202}}"#),
        )
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/v1/users/101/orders"))
        .and(query_param("limit", "10"))
        .and(header_matcher("authorization", "Bearer tok-alice"))
        .and(header_matcher("x-session", "sess-alice"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"orders":[{"id":"ord-a1"}]}"#))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/v1/users/202/orders"))
        .and(query_param("limit", "10"))
        .and(header_matcher("authorization", "Bearer tok-bob"))
        .and(header_matcher("x-session", "sess-bob"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"orders":[{"id":"ord-b1"}]}"#))
        .mount(&server)
        .await;

    // Build a temporary OpenCollection directory with `brunt.yml` scenario using BOTH
    // Tier-1 declarative actions and Tier-2 statically lowered `bru.setVar(...)`!
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir =
        std::env::temp_dir().join(format!("brunt_plan_e2e_{}_{}", std::process::id(), unique));
    std::fs::create_dir_all(dir.join("environments")).unwrap();
    std::fs::write(
        dir.join("opencollection.yml"),
        r#"
opencollection: 1.0.0
info:
  name: E2E Shop
request:
  auth:
    type: bearer
    token: "{{token}}"
"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("environments/Test.yml"),
        format!(
            "name: Test\nvariables:\n  - name: baseUrl\n    value: {}\n",
            server.uri()
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("brunt.yml"),
        r#"
allow_hosts: [127.0.0.1]
scenarios:
  shop:
    env: test
    setup: [login.yml]
    steps: [orders.yml]
    load: { vus: 2, duration: 10s, warmup: 1s }
    fail_if: ["error_rate > 0%"]
"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("login.yml"),
        r#"
info:
  name: Login
  type: http
  seq: 1
http:
  method: POST
  url: "{{baseUrl}}/v1/login"
  auth: none
  body:
    type: json
    data: '{"user":"{{user}}"}'
runtime:
  actions:
    - type: set-variable
      phase: after-response
      selector:
        expression: res.body.token
        method: jsonq
      variable:
        name: token
  scripts:
    - type: after-response
      code: |
        const body = res.getBody();
        bru.setVar("userId", body.user.id);
        bru.setVar("sessionId", res.headers['x-session-id']);
  assertions:
    - expression: res.status
      operator: eq
      value: 200
"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("orders.yml"),
        r#"
info:
  name: List Orders
  type: http
  seq: 2
http:
  method: GET
  url: "{{baseUrl}}/v1/users/{{userId}}/orders"
  auth: inherit
  headers:
    - name: X-Session
      value: "{{sessionId}}"
  params:
    - name: limit
      value: 10
      type: query
runtime:
  assertions:
    - expression: res.status
      operator: eq
      value: 200
    - expression: res.body.orders.length
      operator: eq
      value: 1
    - expression: res.body.orders[0].id
      operator: startsWith
      value: "ord-"
"#,
    )
    .unwrap();

    let collection = load_collection(&dir).expect("temp collection should load");
    let plan = compile_scenario(
        &collection,
        "shop",
        &PlanOptions::default().with_var("user", "alice"),
    )
    .expect("scenario should compile with token/userId/sessionId satisfied by login.yml");
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(plan.setup.len(), 1);
    assert_eq!(plan.steps.len(), 1);
    assert_eq!(plan.setup[0].lowered_scripts, 2);
    assert_eq!(plan.allow_hosts, vec!["127.0.0.1"]);
    // `orders.yml` has dynamic `{{userId}}` in its path, yet `static_host` still resolves `127.0.0.1`.
    assert_eq!(
        plan.steps[0].static_host(&plan.initial_vars).as_deref(),
        Some("127.0.0.1")
    );
    assert_eq!(plan.target_hosts(), vec!["127.0.0.1"]);

    // Run two isolated VUs over `brunt-http`!
    let client = Client::new(ClientConfig::default()).unwrap();
    let mut vu1 = plan.new_vu_state();
    let mut vu2 = plan.new_vu_state();
    vu2.set("user", "bob");

    let mut s1 = client.session();
    let mut s2 = client.session();

    // Setup step for VU 1 (alice) and VU 2 (bob).
    let (login_req_1, _) = plan.setup[0].prepare(&mut vu1).unwrap();
    let login_resp_1 = s1.send(login_req_1).await.unwrap();
    let login_out_1 = plan.setup[0].apply_response(&login_resp_1, &mut vu1);
    assert!(login_out_1.all_assertions_passed());

    let (login_req_2, _) = plan.setup[0].prepare(&mut vu2).unwrap();
    let login_resp_2 = s2.send(login_req_2).await.unwrap();
    let login_out_2 = plan.setup[0].apply_response(&login_resp_2, &mut vu2);
    assert!(login_out_2.all_assertions_passed());

    // Confirm VU isolation: VU 1 has alice's vars, VU 2 has bob's vars.
    assert_eq!(vu1.get("token").as_deref(), Some("tok-alice"));
    assert_eq!(vu1.get("userId").as_deref(), Some("101"));
    assert_eq!(vu2.get("token").as_deref(), Some("tok-bob"));
    assert_eq!(vu2.get("userId").as_deref(), Some("202"));

    // Measured step for both VUs.
    let (orders_req_1, _) = plan.steps[0].prepare(&mut vu1).unwrap();
    let orders_resp_1 = s1.send(orders_req_1).await.unwrap();
    assert_eq!(orders_resp_1.status, StatusCode::OK);
    let orders_out_1 = plan.steps[0].apply_response(&orders_resp_1, &mut vu1);
    assert!(orders_out_1.all_assertions_passed(), "{orders_out_1:?}");

    let (orders_req_2, _) = plan.steps[0].prepare(&mut vu2).unwrap();
    let orders_resp_2 = s2.send(orders_req_2).await.unwrap();
    assert_eq!(orders_resp_2.status, StatusCode::OK);
    let orders_out_2 = plan.steps[0].apply_response(&orders_resp_2, &mut vu2);
    assert!(orders_out_2.all_assertions_passed(), "{orders_out_2:?}");
}

#[test]
fn fails_fast_on_cyclic_variables_unsupported_actions_and_bad_scripts() {
    let mut spec = RequestSpec::new("Cyclic", HttpMethod::Get, "{{a}}/ping");
    spec.headers = vec![KeyValue::new("X-Test", "{{a}}")];
    spec.runtime.variables = vec![
        Variable {
            name: "a".to_owned(),
            value: Some("{{b}}".to_owned()),
            secret: false,
            disabled: false,
        },
        Variable {
            name: "b".to_owned(),
            value: Some("{{a}}".to_owned()),
            secret: false,
            disabled: false,
        },
    ];
    let err = compile_request(&spec, None, &PlanOptions::default()).unwrap_err();
    assert!(matches!(err, PlanError::PreFlightFailed(_)));
    assert!(
        err.diagnostics()
            .iter()
            .any(|d| d.kind == DiagnosticKind::VariableCycle)
    );

    // Unsupported script statement in `tests` phase suggests declarative assertions.
    let bad_test_yaml = r#"
info:
  name: JS Test
  type: http
http:
  method: GET
  url: https://api.example.com/health
runtime:
  scripts:
    - type: tests
      code: |
        test("status is 200", function() {
          expect(res.getStatus()).to.equal(200);
        });
"#;
    let (bad_spec, _) = parse_request_yaml(bad_test_yaml, Some(Path::new("health.yml"))).unwrap();
    let check = check_request(&bad_spec, None, &PlanOptions::default());
    assert_eq!(check.status, RequestStatus::Unsupported);
    assert_eq!(check.diagnostics[0].kind, DiagnosticKind::UnsupportedScript);
    assert_eq!(check.diagnostics[0].file, "health.yml");
    assert!(check.diagnostics[0].line.is_some());
    assert!(check.diagnostics[0].message.contains("runtime.assertions"));

    // Before-request `set-variable` action populates a variable used in the same request.
    let before_yaml = r#"
info:
  name: Before Action
  type: http
http:
  method: GET
  url: "https://api.example.com/v1/{{region}}/status"
runtime:
  actions:
    - type: set-variable
      phase: before-request
      variable: region
      value: us-west
"#;
    let (before_spec, _) = parse_request_yaml(before_yaml, None).unwrap();
    let plan = compile_request(&before_spec, None, &PlanOptions::default())
        .expect("before-request action should satisfy template var");
    let mut vu = plan.new_vu_state();
    let (req, outcomes) = plan.steps[0].prepare(&mut vu).unwrap();
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0].value.as_deref(), Some("us-west"));
    assert_eq!(
        req.url().as_str(),
        "https://api.example.com/v1/us-west/status"
    );

    // Unsupported body type and unsupported action type fail fast with exact lines.
    let bad_body_and_action = r#"
info:
  name: Bad Body Action
  type: http
http:
  method: POST
  url: https://api.example.com/raw
  body:
    type: file
    data: /tmp/bin
runtime:
  actions:
    - type: run-shell
      phase: after-response
"#;
    let (bad_ba, _) = parse_request_yaml(bad_body_and_action, Some(Path::new("bad.yml"))).unwrap();
    let ba_check = check_request(&bad_ba, None, &PlanOptions::default());
    assert_eq!(ba_check.status, RequestStatus::Unsupported);
    assert!(
        ba_check
            .diagnostics
            .iter()
            .any(|d| { d.kind == DiagnosticKind::UnsupportedBody && d.line == Some(9) })
    );
    assert!(
        ba_check
            .diagnostics
            .iter()
            .any(|d| { d.kind == DiagnosticKind::UnsupportedAction && d.line == Some(13) })
    );

    // Missing scenario in `brunt.yml` fails fast.
    let fixture = create_ecommerce_fixture("missing-scenario");
    let ecommerce = load_collection(fixture.path()).unwrap();
    let missing_scen =
        compile_scenario(&ecommerce, "does-not-exist", &PlanOptions::default()).unwrap_err();
    assert!(
        missing_scen
            .diagnostics()
            .iter()
            .any(|d| d.kind == DiagnosticKind::MissingScenario)
    );
}

#[test]
fn resolves_static_hosts_with_dynamic_paths_and_returns_none_for_dynamic_hosts() {
    let mut step_dynamic_path = RequestSpec::new(
        "Dynamic Path",
        HttpMethod::Get,
        "{{baseUrl}}/v1/orders/{{orderId}}?cursor={{nextCursor}}",
    );
    step_dynamic_path
        .runtime
        .actions
        .push(brunt_collection::RuntimeAction {
            action_type: "set-variable".to_owned(),
            phase: brunt_collection::ActionPhase::BeforeRequest,
            selector: None,
            variable: Some(brunt_collection::ActionVariable {
                name: "orderId".to_owned(),
                scope: None,
            }),
            value: Some("123".to_owned()),
            disabled: false,
            source_file: None,
            line: Some(1),
        });
    let plan = compile_request(
        &step_dynamic_path,
        None,
        &PlanOptions::default()
            .with_var("baseUrl", "https://orders.example.com:8443")
            .with_var("nextCursor", "c1"),
    )
    .unwrap();
    assert_eq!(
        plan.steps[0].static_host(&plan.initial_vars).as_deref(),
        Some("orders.example.com")
    );

    // Dynamic host placeholder must return `None` when unresolved (never fabricate a host).
    let dynamic_host_step = RequestSpec::new(
        "Dynamic Host",
        HttpMethod::Get,
        "https://{{tenantHost}}/v1/items",
    );
    let plan_dyn_host = compile_request(
        &dynamic_host_step,
        None,
        &PlanOptions::default().with_var("tenantHost", "a.example.com"),
    )
    .unwrap();
    let empty_store = brunt_plan::VarStore::new();
    assert_eq!(plan_dyn_host.steps[0].static_host(&empty_store), None);

    // Static host with an unresolved dynamic path placeholder still resolves the host.
    let mut path_step = RequestSpec::new(
        "Dynamic Path Unresolved",
        HttpMethod::Get,
        "{{baseUrl}}/payments/{{paymentId}}",
    );
    path_step.inherited_variables = vec![Variable {
        name: "baseUrl".to_owned(),
        value: Some("https://payments.example.com".to_owned()),
        secret: false,
        disabled: false,
    }];
    let path_plan = compile_request(
        &path_step,
        None,
        &PlanOptions::default().with_var("paymentId", "pay-1"),
    )
    .unwrap();
    assert_eq!(
        path_plan.steps[0].static_host(&empty_store).as_deref(),
        Some("payments.example.com")
    );
}

#[test]
fn propagates_collection_folder_and_request_secrets_for_redaction() {
    let mut spec = RequestSpec::new("Secrets", HttpMethod::Get, "https://api.example.com/me");
    spec.inherited_variables = vec![
        Variable {
            name: "colSecret".to_owned(),
            value: Some("col-secret-val".to_owned()),
            secret: true,
            disabled: false,
        },
        Variable {
            name: "runtimeSecret".to_owned(),
            value: None,
            secret: true,
            disabled: false,
        },
    ];
    spec.runtime.variables = vec![Variable {
        name: "reqSecret".to_owned(),
        value: Some("req-secret-val".to_owned()),
        secret: true,
        disabled: false,
    }];
    spec.headers = vec![
        KeyValue::new("X-Col", "{{colSecret}}"),
        KeyValue::new("X-Req", "{{reqSecret}}"),
        KeyValue::new("X-Runtime", "{{runtimeSecret}}"),
    ];

    let plan = compile_request(
        &spec,
        None,
        &PlanOptions::default().with_var("runtimeSecret", "cli-secret-val"),
    )
    .unwrap();
    let vu = plan.new_vu_state();

    // `initial_vars` / `vu` tracks `runtimeSecret` (declared on collection, supplied via CLI).
    assert!(vu.is_secret("colSecret"));
    assert!(vu.is_secret("reqSecret"));
    assert!(vu.is_secret("runtimeSecret"));
    assert_eq!(vu.secret_values(), vec!["cli-secret-val"]);

    // `step.secret_values` and `plan.secret_values` include static collection & request secrets too.
    assert_eq!(
        plan.steps[0].secret_values(&vu),
        vec!["cli-secret-val", "col-secret-val", "req-secret-val"]
    );
    assert_eq!(
        plan.secret_values(&vu),
        vec!["cli-secret-val", "col-secret-val", "req-secret-val"]
    );
}

#[test]
fn deduplicates_mirrored_bruno_query_params_while_preserving_distinct_and_repeated_params() {
    // 1. Bruno export mirroring `limit=25` and `q=hello world` in both `http.url` and `http.params`,
    //    plus extra `sort=asc` and query API key.
    let yaml = r#"
info:
  name: Mirrored Query
  type: http
http:
  method: GET
  url: "https://api.example.com/orders?limit=25&q=hello%20world"
  params:
    - name: limit
      value: 25
      type: query
    - name: q
      value: hello world
      type: query
    - name: sort
      value: asc
      type: query
  auth:
    type: apikey
    key: api_key
    value: k123
    placement: query
"#;
    let (spec, _) = parse_request_yaml(yaml, None).unwrap();
    let plan = compile_request(&spec, None, &PlanOptions::default()).unwrap();
    let req = plan.steps[0].render(&plan.new_vu_state()).unwrap();
    let pairs: Vec<(String, String)> = req
        .url()
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("limit".to_owned(), "25".to_owned()),
            ("q".to_owned(), "hello world".to_owned()),
            ("sort".to_owned(), "asc".to_owned()),
            ("api_key".to_owned(), "k123".to_owned()),
        ]
    );

    // 2. Intentional duplicate keys in `http.params` when only one copy is in `http.url`.
    let dup_yaml = r#"
info:
  name: Repeated Query
  type: http
http:
  method: GET
  url: "https://api.example.com/items?tag=a"
  params:
    - name: tag
      value: a
      type: query
    - name: tag
      value: a
      type: query
"#;
    let (dup_spec, _) = parse_request_yaml(dup_yaml, None).unwrap();
    let dup_plan = compile_request(&dup_spec, None, &PlanOptions::default()).unwrap();
    let dup_req = dup_plan.steps[0].render(&dup_plan.new_vu_state()).unwrap();
    assert_eq!(
        dup_req.url().as_str(),
        "https://api.example.com/items?tag=a&tag=a"
    );

    // 3. `curl -G -d b=2 'https://example.com/search?a=1'` preserves distinct query pairs.
    let curl = parse_curl("curl -G -d b=2 -d b=3 'https://example.com/search?a=1'").unwrap();
    let curl_plan = compile_request(&curl.request, None, &PlanOptions::default()).unwrap();
    let curl_req = curl_plan.steps[0]
        .render(&curl_plan.new_vu_state())
        .unwrap();
    assert_eq!(
        curl_req.url().as_str(),
        "https://example.com/search?a=1&b=2&b=3"
    );
}

#[test]
fn preserves_braces_in_lowered_js_string_literals_and_guards_zero_timeout() {
    let yaml = r#"
info:
  name: Literal Braces
  type: http
http:
  method: GET
  url: https://api.example.com/ping
runtime:
  scripts:
    - type: before-request
      code: bru.setVar("pattern", "{{notAVar}}");
"#;
    let (mut spec, _) = parse_request_yaml(yaml, None).unwrap();
    // Simulate direct caller or `curl --max-time 0` setting `timeout_ms: Some(0)`.
    spec.settings.timeout_ms = Some(0);

    let plan = compile_request(&spec, None, &PlanOptions::default())
        .expect("static JS string literal containing `{{...}}` should not fail as missing var");
    let mut vu = plan.new_vu_state();
    let (req, outcomes) = plan.steps[0].prepare(&mut vu).unwrap();
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0].value.as_deref(), Some("{{notAVar}}"));
    assert_eq!(vu.get("pattern").as_deref(), Some("{{notAVar}}"));
    assert_eq!(req.timeout, None);
}

#[test]
fn supports_builtin_dynamic_variables_and_rejects_unknown_dynamic_names() {
    let yaml = r#"
info:
  name: Dynamic Monitor
  type: http
http:
  method: POST
  url: "https://api.example.com/monitors/{{$randomDomainWord}}?id={{$guid}}"
  headers:
    - name: X-Request-Id
      value: "{{$randomUUID}}"
    - name: X-Timestamp
      value: "{{$timestamp}}"
  body:
    type: json
    data: '{"at":"{{$isoTimestamp}}","n":{{$randomInt}}}'
"#;
    let (spec, _) = parse_request_yaml(yaml, Some(Path::new("monitor.yml"))).unwrap();
    let check = check_request(&spec, None, &PlanOptions::default());
    assert_eq!(
        check.status,
        RequestStatus::Loadable,
        "{:?}",
        check.diagnostics
    );

    let plan = compile_request(&spec, None, &PlanOptions::default()).unwrap();
    // Static host is still resolved cleanly without fabricating random hostnames.
    assert_eq!(plan.target_hosts(), vec!["api.example.com"]);

    let vu = plan.new_vu_state();
    let req1 = plan.steps[0].render(&vu).unwrap();
    let req2 = plan.steps[0].render(&vu).unwrap();
    assert_ne!(
        req1.headers["x-request-id"], req2.headers["x-request-id"],
        "each render should generate a fresh UUID"
    );
    let body1: serde_json::Value = serde_json::from_slice(&req1.body).unwrap();
    assert!(body1["at"].as_str().unwrap().ends_with('Z'));
    assert!(body1["n"].as_u64().unwrap() <= 1000);

    // Explicit `--var` overrides still take precedence over built-in generators.
    let fixed_plan = compile_request(
        &spec,
        None,
        &PlanOptions::default().with_var("$randomDomainWord", "fixedword"),
    )
    .unwrap();
    let fixed_req = fixed_plan.steps[0]
        .render(&fixed_plan.new_vu_state())
        .unwrap();
    assert!(
        fixed_req.url().path().starts_with("/monitors/fixedword"),
        "{}",
        fixed_req.url()
    );

    // Dynamic host placeholder like `https://{{$randomDomainWord}}.example.com` must NOT fabricate a static host.
    let dyn_host_spec = RequestSpec::new(
        "Dyn Host",
        HttpMethod::Get,
        "https://{{$randomDomainWord}}.example.com/ping",
    );
    let dyn_host_plan = compile_request(&dyn_host_spec, None, &PlanOptions::default()).unwrap();
    assert!(dyn_host_plan.target_hosts().is_empty());

    // Unknown `{{$unsupported}}` dynamic variable must still fail fast with exact file & line.
    let bad_yaml = "info:\n  name: Bad Dyn\n  type: http\nhttp:\n  method: GET\n  url: \"https://api.example.com/{{$notARealFaker}}\"\n";
    let (bad_spec, _) = parse_request_yaml(bad_yaml, Some(Path::new("bad-dyn.yml"))).unwrap();
    let bad_check = check_request(&bad_spec, None, &PlanOptions::default());
    assert_eq!(bad_check.status, RequestStatus::Unsupported);
    assert_eq!(
        bad_check.diagnostics[0].kind,
        DiagnosticKind::UnsupportedDynamicVariable
    );
    assert!(
        bad_check.diagnostics[0]
            .message
            .contains("unsupported dynamic variable")
    );
}

#[test]
fn check_collection_surfaces_per_file_parse_errors_without_hiding_valid_requests() {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "brunt_plan_resilient_{}_{}",
        std::process::id(),
        unique
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("opencollection.yml"),
        "opencollection: 1.0.0\ninfo:\n  name: Resilient\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("brunt.yml"),
        "scenarios:\n  good:\n    steps: [valid.yml]\n  bad:\n    steps: [broken.yml]\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("valid.yml"),
        "info:\n  name: Valid Ping\n  type: http\nhttp:\n  method: GET\n  url: https://api.example.com/ping\n",
    )
    .unwrap();
    std::fs::write(dir.join("broken.yml"), "http:\n  method: [unclosed\n").unwrap();

    let collection = load_collection(&dir).expect("collection loads resiliently");
    let report = check_collection(&collection, &PlanOptions::default());
    assert!(!report.is_ok());
    assert_eq!(report.loadable_count(), 1);
    assert_eq!(report.unsupported_count(), 1);
    assert!(report.errors().iter().any(|d| {
        d.kind == DiagnosticKind::ParseError
            && d.kind.as_str() == "parse_error"
            && d.file.ends_with("broken.yml")
            && d.line.is_some()
    }));

    // Scenario referencing only valid files still compiles cleanly!
    let good_plan = compile_scenario(&collection, "good", &PlanOptions::default())
        .expect("scenario using valid files should compile despite unrelated broken file");
    assert_eq!(good_plan.steps.len(), 1);

    // Scenario referencing the broken file surfaces the exact `ParseError` rather than "not found".
    let bad_err = compile_scenario(&collection, "bad", &PlanOptions::default()).unwrap_err();
    assert!(
        bad_err
            .diagnostics()
            .iter()
            .any(|d| d.kind == DiagnosticKind::ParseError && d.file.ends_with("broken.yml"))
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn check_and_compile_reject_bundled_and_empty_collections_and_separate_missing_vars() {
    let bundled_dir = FixtureDir::new("bundled-check");
    bundled_dir.write(
        "opencollection.yml",
        r#"opencollection: 1.0.0
info:
  name: Bundled API
items:
  - info:
      name: Login
      type: http
    http:
      method: POST
      url: https://api.example.com/login
"#,
    );
    let bundled_col = load_collection(bundled_dir.path()).unwrap();
    let bundled_report = check_collection(&bundled_col, &PlanOptions::default());
    assert!(!bundled_report.is_ok());
    assert_eq!(bundled_report.requests.len(), 0);
    assert!(bundled_report.global_diagnostics.iter().any(|d| {
        d.kind == DiagnosticKind::UnsupportedFormat
            && d.line == Some(4)
            && d.file.ends_with("opencollection.yml")
    }));
    let bundled_err = compile_collection(&bundled_col, &PlanOptions::default()).unwrap_err();
    assert!(
        bundled_err
            .diagnostics()
            .iter()
            .any(|d| d.kind == DiagnosticKind::UnsupportedFormat)
    );

    // Empty unbundled collection must also fail instead of reporting ok.
    let empty_dir = FixtureDir::new("empty-check");
    empty_dir.write(
        "opencollection.yml",
        "opencollection: 1.0.0\ninfo:\n  name: Empty\nbundled: false\n",
    );
    let empty_col = load_collection(empty_dir.path()).unwrap();
    let empty_report = check_collection(&empty_col, &PlanOptions::default());
    assert!(!empty_report.is_ok());
    assert!(
        empty_report
            .global_diagnostics
            .iter()
            .any(|d| d.kind == DiagnosticKind::EmptyCollection)
    );
    let empty_err = compile_collection(&empty_col, &PlanOptions::default()).unwrap_err();
    assert!(
        empty_err
            .diagnostics()
            .iter()
            .any(|d| d.kind == DiagnosticKind::EmptyCollection)
    );

    // Requests blocked only by missing local/secret variables are classified separately
    // from requests blocked by unsupported features.
    let mixed_dir = FixtureDir::new("missing-vars-split");
    mixed_dir.write(
        "opencollection.yml",
        "opencollection: 1.0.0\ninfo:\n  name: Mixed\nbundled: false\n",
    );
    mixed_dir.write(
        "environments/local.yml",
        "name: local\nvariables:\n  - name: baseUrl\n    value: http://127.0.0.1:8080\n  - name: apiToken\n    secret: true\n",
    );
    mixed_dir.write(
        "ready.yml",
        "info:\n  name: Ready\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: http://127.0.0.1:8080/health\n",
    );
    mixed_dir.write(
        "needs-vars.yml",
        "info:\n  name: Needs Vars\n  type: http\n  seq: 2\nhttp:\n  method: GET\n  url: \"{{baseUrl}}/orders\"\n  auth:\n    type: bearer\n    token: \"{{apiToken}}\"\n",
    );
    mixed_dir.write(
        "unsupported-with-vars.yml",
        "info:\n  name: Script And Vars\n  type: http\n  seq: 3\nhttp:\n  method: GET\n  url: \"{{baseUrl}}/orders\"\nruntime:\n  scripts:\n    - type: tests\n      code: test('ok', () => expect(res.status).to.equal(200));\n",
    );

    let mixed_col = load_collection(mixed_dir.path()).unwrap();
    let mixed_report = check_collection(&mixed_col, &PlanOptions::default().with_env("local"));
    assert!(!mixed_report.is_ok());
    assert_eq!(mixed_report.loadable_count(), 1);
    assert_eq!(mixed_report.missing_variables_count(), 1);
    assert_eq!(mixed_report.unsupported_count(), 1);

    let needs_vars = mixed_report
        .requests
        .iter()
        .find(|r| r.name == "Needs Vars")
        .unwrap();
    assert_eq!(needs_vars.status, RequestStatus::MissingVariables);

    let script_and_vars = mixed_report
        .requests
        .iter()
        .find(|r| r.name == "Script And Vars")
        .unwrap();
    assert_eq!(script_and_vars.status, RequestStatus::Unsupported);
}
