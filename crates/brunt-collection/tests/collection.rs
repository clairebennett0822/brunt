//! Integration tests covering OpenCollection YAML collection loading,
//! multi-level auth/header/variable/script inheritance, environments, `brunt.yml`,
//! unknown-field warnings, and real-world `curl` command parsing.

use std::path::{Path, PathBuf};
use std::time::Duration;

use brunt_collection::{
    ActionPhase, ApiKeyPlacement, AuthConfig, CollectionError, HttpMethod, KeyValue,
    MultipartValue, ParamKind, RequestBody, RequestSpec, ResolvedAuth, ScriptPhase,
    load_collection, load_request_file, parse_brunt_config_yaml, parse_curl,
    parse_environment_yaml, parse_request_yaml,
};

fn ecommerce_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ecommerce")
}

#[test]
fn loads_full_collection_with_inheritance_environments_and_brunt_config() {
    let root = ecommerce_root();
    let collection = load_collection(&root).expect("fixture collection should load");

    assert_eq!(collection.name, "E-Commerce API");
    assert_eq!(collection.version.as_deref(), Some("1.2.0"));
    assert_eq!(collection.spec_version.as_deref(), Some("1.0.0"));
    assert_eq!(
        collection.auth,
        AuthConfig::Bearer {
            token: "{{token}}".to_owned(),
        }
    );

    // Deterministic seq ordering across folders and requests; ignored-dir excluded.
    let request_names: Vec<&str> = collection
        .requests()
        .into_iter()
        .map(|r| r.name.as_str())
        .collect();
    assert_eq!(
        request_names,
        vec![
            "Login",
            "List Orders",
            "Create Order",
            "Upload Receipt",
            "Public Health",
            "Order Detail",
            "Audit Log",
        ]
    );
    assert!(!request_names.contains(&"Should Never Load"));

    // Non-HTTP requests are surfaced cleanly rather than failing collection load.
    let unsupported = collection.unsupported_requests();
    assert_eq!(unsupported.len(), 1);
    assert_eq!(unsupported[0].name, "Health GraphQL");
    assert_eq!(unsupported[0].request_type, "graphql");
    assert_eq!(unsupported[0].line, Some(3));

    // Environments loaded cleanly, including secret vars without value and numeric scalars.
    assert_eq!(collection.environments.len(), 2);
    let local = collection
        .environment("local")
        .expect("case-insensitive lookup");
    assert_eq!(local.name, "Local");
    let secret = local
        .variables
        .iter()
        .find(|v| v.name == "apiSecret")
        .expect("secret variable");
    assert!(secret.secret);
    assert_eq!(secret.value, None);
    let disabled = local
        .variables
        .iter()
        .find(|v| v.name == "disabledFlag")
        .expect("disabled variable");
    assert!(disabled.disabled);

    let staging = collection.environment("Staging").expect("staging env");
    let port = staging
        .variables
        .iter()
        .find(|v| v.name == "port")
        .expect("numeric scalar variable");
    assert_eq!(port.value.as_deref(), Some("8443"));

    // brunt.yml auto-loaded and scenario paths resolve against the collection.
    let brunt_cfg = collection.brunt_config.as_ref().expect("brunt.yml loaded");
    assert_eq!(brunt_cfg.allow_hosts, vec!["staging.example.com"]);
    let checkout = &brunt_cfg.scenarios["checkout"];
    assert_eq!(checkout.env.as_deref(), Some("staging"));
    assert_eq!(checkout.load.vus, Some(20));
    assert_eq!(checkout.load.duration, Some(Duration::from_secs(60)));
    assert_eq!(checkout.load.warmup, Some(Duration::from_secs(5)));
    assert_eq!(checkout.fail_if, vec!["p99 > 300ms", "error_rate > 1%"]);
    assert_eq!(
        collection
            .find_request(&checkout.setup[0])
            .expect("setup request")
            .name,
        "Login"
    );
    assert_eq!(
        collection
            .find_request(&checkout.steps[1])
            .expect("step request")
            .name,
        "Create Order"
    );
}

#[test]
fn resolves_multilevel_auth_headers_variables_and_scripts() {
    let collection = load_collection(ecommerce_root()).expect("fixture collection");

    // 1. Login inherits folder Basic auth (overriding collection Bearer).
    let login = collection.find_request("auth/login.yml").expect("login");
    assert_eq!(login.auth, AuthConfig::Inherit);
    assert_eq!(
        login.effective_auth,
        ResolvedAuth::Basic {
            username: "{{user}}".to_owned(),
            password: "{{password}}".to_owned(),
        }
    );
    // Effective headers merge collection -> folder -> request, overriding case-insensitively and dropping disabled.
    let effective_headers = login.effective_headers();
    assert_eq!(effective_headers.len(), 3);
    assert_eq!(effective_headers[0].name, "X-Client");
    assert_eq!(effective_headers[0].value, "brunt-suite");
    assert_eq!(effective_headers[1].name, "Content-Type");
    assert_eq!(effective_headers[1].value, "application/json");
    assert_eq!(effective_headers[2].name, "X-Override-Me");
    assert_eq!(effective_headers[2].value, "from-login-request");
    // Inherited variables include collection + auth folder.
    let var_names: Vec<&str> = login
        .inherited_variables
        .iter()
        .map(|v| v.name.as_str())
        .collect();
    assert_eq!(var_names, vec!["baseUrl", "apiVersion", "realm"]);
    // timeout: 0 in Bruno means no per-request timeout override.
    assert_eq!(login.settings.timeout_ms, None);
    assert_eq!(login.settings.max_redirects, Some(5));
    // Declarative actions & assertions parsed with exact line numbers and unquoted numeric values.
    assert_eq!(login.runtime.actions.len(), 1);
    let action = &login.runtime.actions[0];
    assert_eq!(action.action_type, "set-variable");
    assert_eq!(action.phase, ActionPhase::AfterResponse);
    assert_eq!(
        action.selector.as_ref().map(|s| s.expression.as_str()),
        Some("res.body.token")
    );
    assert_eq!(
        action.variable.as_ref().map(|v| v.name.as_str()),
        Some("token")
    );
    assert_eq!(action.line, Some(28));
    assert_eq!(login.runtime.assertions.len(), 1);
    assert_eq!(login.runtime.assertions[0].value, "200");
    assert_eq!(login.runtime.assertions[0].line, Some(37));

    // 2. List Orders inherits through orders/folder.yml (`auth: inherit`) up to collection Bearer.
    let list = collection.find_request("orders/list.yml").expect("list");
    assert_eq!(
        list.effective_auth,
        ResolvedAuth::Bearer {
            token: "{{token}}".to_owned(),
        }
    );
    assert_eq!(list.params.len(), 2);
    assert_eq!(list.params[0].kind, ParamKind::Query);
    assert_eq!(list.params[0].value, "25");
    assert_eq!(list.params[1].kind, ParamKind::Path);
    assert_eq!(list.settings.timeout_ms, Some(3000));
    // Folder pre-request script is propagated to requests in that folder.
    assert_eq!(list.inherited_scripts.len(), 1);
    assert_eq!(list.inherited_scripts[0].phase, ScriptPhase::BeforeRequest);
    assert_eq!(list.inherited_scripts[0].line, Some(10));

    // 3. Order Detail inherits through two folders (nested/ -> orders/ -> collection root).
    let detail = collection
        .find_request("orders/nested/detail.yml")
        .expect("detail");
    assert_eq!(
        detail.effective_auth,
        ResolvedAuth::Bearer {
            token: "{{token}}".to_owned(),
        }
    );

    // 4. Create Order uses API Key in header + form-urlencoded body.
    let create = collection
        .find_request("orders/create.yml")
        .expect("create");
    assert_eq!(
        create.effective_auth,
        ResolvedAuth::ApiKey {
            key: "X-API-Key".to_owned(),
            value: "{{apiKey}}".to_owned(),
            placement: ApiKeyPlacement::Header,
        }
    );
    match &create.body {
        RequestBody::FormUrlEncoded(fields) => {
            assert_eq!(fields.len(), 3);
            assert_eq!(fields[1].value, "2");
            assert!(fields[2].disabled);
        }
        other => panic!("expected form-urlencoded body, got {other:?}"),
    }

    // 5. Upload Receipt uses API Key in query + multipart-form + scripts with exact lines.
    let upload = collection
        .find_request("orders/upload.yml")
        .expect("upload");
    assert_eq!(
        upload.effective_auth,
        ResolvedAuth::ApiKey {
            key: "api_key".to_owned(),
            value: "{{queryKey}}".to_owned(),
            placement: ApiKeyPlacement::Query,
        }
    );
    match &upload.body {
        RequestBody::MultipartForm(fields) => {
            assert_eq!(fields.len(), 2);
            assert_eq!(fields[0].value, MultipartValue::Text("invoice".to_owned()));
            assert_eq!(
                fields[1].value,
                MultipartValue::Files(vec!["/tmp/receipt.pdf".to_owned()])
            );
        }
        other => panic!("expected multipart-form body, got {other:?}"),
    }
    assert_eq!(upload.runtime.scripts.len(), 2);
    assert_eq!(upload.runtime.scripts[0].phase, ScriptPhase::BeforeRequest);
    assert_eq!(upload.runtime.scripts[0].line, Some(28));
    assert_eq!(upload.runtime.scripts[1].phase, ScriptPhase::AfterResponse);
    assert_eq!(upload.runtime.scripts[1].line, Some(30));

    // 6. Public Health omits `auth` -> ResolvedAuth::None (does NOT inherit Bearer).
    let public = collection
        .find_request("orders/public-health.yml")
        .expect("public");
    assert_eq!(public.auth, AuthConfig::None);
    assert_eq!(public.effective_auth, ResolvedAuth::None);

    // 7. Audit Log inherits unsupported `oauth2` from admin/folder.yml with exact source file & line.
    let audit = collection.find_request("admin/audit.yml").expect("audit");
    match &audit.effective_auth {
        ResolvedAuth::Unsupported {
            auth_type,
            source_file,
            line,
        } => {
            assert_eq!(auth_type, "oauth2");
            assert!(
                source_file
                    .as_ref()
                    .is_some_and(|p| p.ends_with(Path::new("admin/folder.yml")))
            );
            assert_eq!(*line, Some(8));
        }
        other => panic!("expected unsupported oauth2 auth, got {other:?}"),
    }
}

#[test]
fn emits_non_fatal_warnings_with_line_numbers_for_unknown_yaml_fields() {
    let collection = load_collection(ecommerce_root()).expect("fixture collection");

    assert_eq!(collection.warnings.len(), 2, "{:?}", collection.warnings);
    assert!(
        collection.warnings.iter().any(|w| {
            w.field.as_deref() == Some("http.experimentalFlag")
                && w.line == Some(24)
                && w.file
                    .as_ref()
                    .is_some_and(|f| f.ends_with(Path::new("auth/login.yml")))
        }),
        "expected http.experimentalFlag warning, got {:?}",
        collection.warnings
    );
    assert!(
        collection.warnings.iter().any(|w| {
            w.field.as_deref() == Some("customEnvMeta")
                && w.line == Some(2)
                && w.file
                    .as_ref()
                    .is_some_and(|f| f.ends_with(Path::new("environments/Staging.yml")))
        }),
        "expected customEnvMeta warning, got {:?}",
        collection.warnings
    );
}

#[test]
fn loads_single_request_file_with_enclosing_collection_inheritance() {
    let detail_path = ecommerce_root().join("orders/nested/detail.yml");
    let loaded = load_request_file(&detail_path).expect("load single request");

    assert_eq!(loaded.request.name, "Order Detail");
    assert_eq!(
        loaded.collection_root.as_deref(),
        Some(ecommerce_root().as_path())
    );
    assert_eq!(
        loaded.request.effective_auth,
        ResolvedAuth::Bearer {
            token: "{{token}}".to_owned(),
        }
    );
    assert_eq!(loaded.request.inherited_scripts.len(), 1);
    assert!(loaded.environment("staging").is_some());
    assert!(loaded.brunt_config.is_some());

    let login_loaded =
        load_request_file(ecommerce_root().join("auth/login.yml")).expect("load login request");
    assert_eq!(
        login_loaded.request.effective_auth,
        ResolvedAuth::Basic {
            username: "{{user}}".to_owned(),
            password: "{{password}}".to_owned(),
        }
    );
}

#[test]
fn supports_nested_opencollection_auth_variants_and_action_shorthand() {
    let bearer_yaml = r#"
info:
  name: Nested Bearer
  type: http
http:
  method: get
  url: https://api.example.com/me
  auth:
    type: bearer
    bearer:
      token: "{{tok}}"
      extraAuthKey: 1
runtime:
  actions:
    - type: set-variable
      phase: after-response
      variable: userId
      selector:
        type: jsonq
        expression: $.id
"#;
    let (req, warnings) = parse_request_yaml(bearer_yaml, Some(Path::new("me.yml"))).unwrap();
    assert_eq!(req.method, HttpMethod::Get);
    assert_eq!(
        req.effective_auth,
        ResolvedAuth::Bearer {
            token: "{{tok}}".to_owned(),
        }
    );
    assert_eq!(
        req.runtime.actions[0]
            .variable
            .as_ref()
            .map(|v| v.name.as_str()),
        Some("userId")
    );
    assert_eq!(
        req.runtime.actions[0]
            .selector
            .as_ref()
            .map(|s| s.method.as_str()),
        Some("jsonq")
    );
    assert_eq!(warnings.len(), 1);
    assert_eq!(
        warnings[0].field.as_deref(),
        Some("http.auth.bearer.extraAuthKey")
    );

    let apikey_yaml = r#"
http:
  method: GET
  url: https://api.example.com/weather
  auth:
    type: apikey
    apiKey:
      key: X-Weather-Key
      value: secret
      in: query
"#;
    let (req, warnings) = parse_request_yaml(apikey_yaml, None).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(
        req.effective_auth,
        ResolvedAuth::ApiKey {
            key: "X-Weather-Key".to_owned(),
            value: "secret".to_owned(),
            placement: ApiKeyPlacement::Query,
        }
    );
}

#[test]
fn reports_actionable_errors_for_missing_root_bad_yaml_and_bad_config() {
    let missing = load_collection(ecommerce_root().join("orders")).unwrap_err();
    assert!(matches!(missing, CollectionError::MissingRoot { .. }));

    let bad_yaml = "http:\n  method: [unterminated\n";
    let err = parse_request_yaml(bad_yaml, Some(Path::new("broken.yml"))).unwrap_err();
    match err {
        CollectionError::Yaml { path, line, .. } => {
            assert_eq!(path, PathBuf::from("broken.yml"));
            assert!(line.is_some());
        }
        other => panic!("expected Yaml error, got {other:?}"),
    }

    let missing_url = "http:\n  method: GET\n";
    assert!(matches!(
        parse_request_yaml(missing_url, None).unwrap_err(),
        CollectionError::InvalidRequest { .. }
    ));

    let bad_env = parse_environment_yaml("", Some(Path::new("empty.yml"))).unwrap();
    assert_eq!(bad_env.0.name, "empty");
    assert!(bad_env.0.variables.is_empty());

    let bad_brunt = "scenarios:\n  s:\n    load:\n      duration: 30\n";
    assert!(matches!(
        parse_brunt_config_yaml(bad_brunt, None).unwrap_err(),
        CollectionError::InvalidConfig { .. }
    ));
}

#[test]
fn parses_real_world_curl_commands() {
    // 1. Chrome DevTools style copy-as-cURL
    let chrome = r#"
curl 'https://api.example.com/v2/items?sort=asc' \
  -H 'accept: application/json' \
  -H 'authorization: Bearer tok_123' \
  -H 'content-type: application/json' \
  -b 'session=xyz' \
  --data-raw $'{"name":"widget","tags":["a","b"]}' \
  --compressed
"#;
    let parsed = parse_curl(chrome).unwrap();
    assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);
    assert_eq!(parsed.request.method, HttpMethod::Post);
    assert_eq!(
        parsed.request.url,
        "https://api.example.com/v2/items?sort=asc"
    );
    assert_eq!(
        parsed.request.body,
        RequestBody::Json(r#"{"name":"widget","tags":["a","b"]}"#.to_owned())
    );
    assert!(
        parsed
            .request
            .headers
            .iter()
            .any(|h| h.name == "Cookie" && h.value == "session=xyz")
    );

    // 2. Form-urlencoded with multiple -d flags and attached short flags
    let form = "curl -XPUT --header='Content-Type: application/x-www-form-urlencoded' -d a=1 -d b=two https://api.example.com/form";
    let parsed = parse_curl(form).unwrap();
    assert_eq!(parsed.request.method, HttpMethod::Put);
    match parsed.request.body {
        RequestBody::FormUrlEncoded(fields) => {
            assert_eq!(fields.len(), 2);
            assert_eq!(fields[0].name, "a");
            assert_eq!(fields[0].value, "1");
            assert_eq!(fields[1].name, "b");
            assert_eq!(fields[1].value, "two");
        }
        other => panic!("expected FormUrlEncoded, got {other:?}"),
    }

    // 3. Multipart upload with file and text
    let multipart = "curl -F title=hello -F doc=@/tmp/a.pdf https://api.example.com/upload";
    let parsed = parse_curl(multipart).unwrap();
    assert_eq!(parsed.request.method, HttpMethod::Post);
    match parsed.request.body {
        RequestBody::MultipartForm(fields) => {
            assert_eq!(fields.len(), 2);
            assert_eq!(fields[0].value, MultipartValue::Text("hello".to_owned()));
            assert_eq!(
                fields[1].value,
                MultipartValue::Files(vec!["/tmp/a.pdf".to_owned()])
            );
        }
        other => panic!("expected MultipartForm, got {other:?}"),
    }

    // 4. HEAD request + redirect limits + proxy warning
    let head =
        "curl -I -L --max-redirs 3 --proxy http://127.0.0.1:8888 https://api.example.com/ping";
    let parsed = parse_curl(head).unwrap();
    assert_eq!(parsed.request.method, HttpMethod::Head);
    assert_eq!(parsed.request.settings.follow_redirects, Some(true));
    assert_eq!(parsed.request.settings.max_redirects, Some(3));
    assert_eq!(parsed.warnings.len(), 1);
}

#[test]
fn preserves_same_scope_repeated_headers_while_overriding_across_scopes() {
    let mut req = RequestSpec::new("Repeated", HttpMethod::Get, "https://api.example.com/items");
    req.inherited_headers = vec![
        KeyValue::new("X-Inherited-Multi", "a"),
        KeyValue::new("X-Inherited-Multi", "b"),
        KeyValue::new("Cache-Control", "max-age=60"),
        KeyValue::new("X-Keep", "parent"),
    ];
    req.headers = vec![
        KeyValue::new("cache-control", "no-cache"),
        KeyValue::new("Cache-Control", "no-store"),
        KeyValue {
            name: "X-Keep".to_owned(),
            value: "disabled-override".to_owned(),
            disabled: true,
        },
        KeyValue::new("X-Custom", "one"),
        KeyValue::new("X-Custom", "two"),
    ];

    let effective = req.effective_headers();
    let pairs: Vec<(&str, &str)> = effective
        .iter()
        .map(|h| (h.name.as_str(), h.value.as_str()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("X-Inherited-Multi", "a"),
            ("X-Inherited-Multi", "b"),
            ("X-Keep", "parent"),
            ("cache-control", "no-cache"),
            ("Cache-Control", "no-store"),
            ("X-Custom", "one"),
            ("X-Custom", "two"),
        ]
    );
}

#[test]
fn handles_structured_docs_and_explicit_null_yaml_lists() {
    // Request with explicit null/empty list keys parses cleanly without failing.
    let request_yaml = r#"
info:
  name: Null Lists
  type: http
  tags:
http:
  method: GET
  url: https://api.example.com/nulls
  headers:
  params: null
runtime:
  variables: null
  actions:
  assertions: ~
  scripts:
"#;
    let (req, warnings) = parse_request_yaml(request_yaml, Some(Path::new("nulls.yml"))).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(req.tags.is_empty());
    assert!(req.headers.is_empty());
    assert!(req.params.is_empty());
    assert!(req.runtime.variables.is_empty());
    assert!(req.runtime.actions.is_empty());
    assert!(req.runtime.assertions.is_empty());
    assert!(req.runtime.scripts.is_empty());

    // Environment with `variables: null` parses cleanly.
    let (env, env_warnings) =
        parse_environment_yaml("name: Empty\nvariables: null\n", None).unwrap();
    assert!(env_warnings.is_empty(), "{env_warnings:?}");
    assert_eq!(env.name, "Empty");
    assert!(env.variables.is_empty());

    // brunt.yml with explicit null list/map keys parses cleanly.
    let (cfg, cfg_warnings) = parse_brunt_config_yaml(
        "allow_hosts:\nscenarios:\n  smoke:\n    setup:\n    steps: null\n    fail_if: ~\n",
        None,
    )
    .unwrap();
    assert!(cfg_warnings.is_empty(), "{cfg_warnings:?}");
    assert!(cfg.allow_hosts.is_empty());
    assert!(cfg.scenarios["smoke"].setup.is_empty());
    assert!(cfg.scenarios["smoke"].steps.is_empty());
    assert!(cfg.scenarios["smoke"].fail_if.is_empty());

    // Collection root with structured `docs:` mapping and null lists loads cleanly.
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "brunt_collection_null_docs_{}_{}",
        std::process::id(),
        unique
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("opencollection.yml"),
        r#"
opencollection: 1.0.0
info:
  name: Structured Docs Collection
docs:
  content: |
    # Overview
    Structured documentation block.
  type: text/markdown
request:
  headers:
  variables: null
  scripts:
  actions: null
runtime:
  variables:
  scripts: null
  actions:
extensions:
  bruno:
    ignore: null
"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("ping.yml"),
        "info:\n  name: Ping\n  type: http\nhttp:\n  method: GET\n  url: https://api.example.com/ping\n",
    )
    .unwrap();

    let result = load_collection(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    let collection = result.expect("collection with structured docs and null lists should load");
    assert_eq!(collection.name, "Structured Docs Collection");
    assert!(collection.warnings.is_empty(), "{:?}", collection.warnings);
    assert_eq!(collection.requests().len(), 1);
}

#[test]
fn merges_repeated_headers_across_collection_and_folder_scopes() {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "brunt_collection_repeated_headers_{}_{}",
        std::process::id(),
        unique
    ));
    let sub = dir.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(
        dir.join("opencollection.yml"),
        r#"
opencollection: 1.0.0
info:
  name: Repeated Headers
request:
  headers:
    - name: X-Keep-Multi
      value: col-1
    - name: X-Keep-Multi
      value: col-2
    - name: X-Overridden
      value: from-col
"#,
    )
    .unwrap();
    std::fs::write(
        sub.join("folder.yml"),
        r#"
info:
  name: Sub
  type: folder
request:
  headers:
    - name: X-Overridden
      value: from-folder-1
    - name: X-Overridden
      value: from-folder-2
"#,
    )
    .unwrap();
    std::fs::write(
        sub.join("req.yml"),
        r#"
info:
  name: Req
  type: http
http:
  method: GET
  url: https://api.example.com/req
  headers:
    - name: Cache-Control
      value: no-cache
    - name: Cache-Control
      value: no-store
"#,
    )
    .unwrap();

    let result = load_collection(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    let collection = result.expect("collection should load");
    let req = collection.find_request("sub/req.yml").expect("req");
    let effective = req.effective_headers();
    let pairs: Vec<(&str, &str)> = effective
        .iter()
        .map(|h| (h.name.as_str(), h.value.as_str()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("X-Keep-Multi", "col-1"),
            ("X-Keep-Multi", "col-2"),
            ("X-Overridden", "from-folder-1"),
            ("X-Overridden", "from-folder-2"),
            ("Cache-Control", "no-cache"),
            ("Cache-Control", "no-store"),
        ]
    );
}

#[test]
fn handles_real_world_opencollection_compatibility_patterns() {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "brunt_collection_compat_{}_{}",
        std::process::id(),
        unique
    ));
    let skipped_dir = dir.join("scratch-ignored");
    let ws_dir = dir.join("WebSocket");
    let env_dir = dir.join("environments");
    std::fs::create_dir_all(&skipped_dir).unwrap();
    std::fs::create_dir_all(&ws_dir).unwrap();
    std::fs::create_dir_all(&env_dir).unwrap();

    // Root uses `extensions.ignore`, `extensions.presets`, and `extensions.bruno.presets`.
    std::fs::write(
        dir.join("opencollection.yml"),
        r#"
opencollection: 1.0.0
info:
  name: Real World Compat
extensions:
  ignore:
    - scratch-ignored
  presets:
    request:
      type: http
  bruno:
    presets:
      request:
        url: https://api.example.com
"#,
    )
    .unwrap();

    // Ignored directory via `extensions.ignore` should not load.
    std::fs::write(
        skipped_dir.join("ignored.yml"),
        "info:\n  name: Ignored\n  type: http\nhttp:\n  method: GET\n  url: https://example.com\n",
    )
    .unwrap();

    // Stray OpenAPI 3.0 spec should be skipped with a warning rather than failing load_collection.
    std::fs::write(
        dir.join("solutions.yaml"),
        r#"
openapi: 3.0.3
info:
  title: Example API
  version: 1.0.0
paths:
  /health:
    get:
      responses:
        "200":
          description: ok
"#,
    )
    .unwrap();

    // Valid HTTP request with typed `{ type, data }` variables.
    std::fs::write(
        dir.join("typed-vars.yml"),
        r#"
info:
  name: Typed Vars
  type: http
  seq: 1
http:
  method: GET
  url: "https://api.example.com/items?count={{socketCount}}&flag={{enabled}}"
runtime:
  variables:
    - name: socketCount
      value:
        type: number
        data: "2"
    - name: enabled
      value:
        type: boolean
        data: true
    - name: emptyTyped
      value:
        type: string
        data: null
"#,
    )
    .unwrap();

    // Non-HTTP WebSocket request with WebSocket-specific sections & typed variables
    // must surface as UnsupportedRequest instead of aborting collection load.
    std::fs::write(
        ws_dir.join("json-message-variants.yml"),
        r#"
info:
  name: WS Variants
  type: websocket
  seq: 2
websocket:
  url: wss://ws.example.com/stream
  message:
    type: json
    data: '{"hello":true}'
runtime:
  variables:
    - name: socketCount
      value:
        type: number
        data: "2"
settings:
  timeout: "30s"
"#,
    )
    .unwrap();

    // Malformed YAML file must be recorded in `invalid_files` without aborting the valid files.
    std::fs::write(dir.join("broken.yml"), "http:\n  method: [unterminated\n").unwrap();

    // One valid environment + one malformed environment.
    std::fs::write(
        env_dir.join("Prod.yml"),
        "name: Prod\nvariables:\n  - name: retries\n    value:\n      type: number\n      data: 3\n",
    )
    .unwrap();
    std::fs::write(env_dir.join("BrokenEnv.yml"), "name: [bad\n").unwrap();

    let result = load_collection(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    let collection = result.expect("collection should load resiliently despite stray/broken files");

    // Zero unknown-field warnings for `extensions.ignore` / `presets` / `extensions.bruno.presets`.
    assert!(
        !collection.warnings.iter().any(|w| w
            .field
            .as_deref()
            .is_some_and(|f| f.contains("presets") || f.contains("ignore"))),
        "unexpected extension warnings: {:?}",
        collection.warnings
    );

    // OpenAPI spec emitted a skip warning.
    assert!(
        collection.warnings.iter().any(|w| {
            w.file
                .as_ref()
                .is_some_and(|f| f.ends_with("solutions.yaml"))
                && w.message.contains("openapi")
        }),
        "expected OpenAPI skip warning, got {:?}",
        collection.warnings
    );

    // Valid HTTP request loaded with typed variable values extracted cleanly; ignored dir excluded.
    let requests = collection.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].name, "Typed Vars");
    assert_eq!(requests[0].runtime.variables[0].value.as_deref(), Some("2"));
    assert_eq!(
        requests[0].runtime.variables[1].value.as_deref(),
        Some("true")
    );
    assert_eq!(requests[0].runtime.variables[2].value, None);

    // Valid environment loaded typed variable too.
    let prod = collection.environment("Prod").expect("Prod env loaded");
    assert_eq!(prod.variables[0].value.as_deref(), Some("3"));

    // WebSocket request surfaced cleanly as UnsupportedRequest.
    let unsupported = collection.unsupported_requests();
    assert_eq!(unsupported.len(), 1);
    assert_eq!(unsupported[0].name, "WS Variants");
    assert_eq!(unsupported[0].request_type, "websocket");
    assert_eq!(unsupported[0].line, Some(4));

    // Malformed request + malformed environment recorded in `invalid_files` with line numbers.
    assert_eq!(
        collection.invalid_files().len(),
        2,
        "{:?}",
        collection.invalid_files()
    );
    assert!(
        collection
            .invalid_files()
            .iter()
            .any(|inv| { inv.path.ends_with("broken.yml") && inv.line.is_some() })
    );
    assert!(
        collection
            .invalid_files()
            .iter()
            .any(|inv| { inv.path.ends_with("BrokenEnv.yml") && inv.line.is_some() })
    );
}

#[test]
fn detects_bundled_opencollection_manifests_with_inline_items_or_flag() {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "brunt_collection_bundled_{}_{}",
        std::process::id(),
        unique
    ));
    std::fs::create_dir_all(&dir).unwrap();

    // Case 1: Inline `items:` without explicit `bundled: true`.
    let manifest_path = dir.join("opencollection.yml");
    std::fs::write(
        &manifest_path,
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
    )
    .unwrap();

    let col = load_collection(&dir).expect("bundled root should load with metadata");
    let bundled = col
        .bundled_manifest
        .as_ref()
        .expect("bundled manifest should be detected");
    assert_eq!(bundled.path, manifest_path);
    assert_eq!(bundled.line, Some(4));
    assert!(
        !col.warnings
            .iter()
            .any(|w| w.field.as_deref() == Some("items")),
        "items should not be reported as an unknown field warning: {:?}",
        col.warnings
    );

    // Passing the bundled file directly to `load_request_file` gives an actionable error.
    let single_err = load_request_file(&manifest_path).unwrap_err();
    let msg = single_err.to_string();
    assert!(msg.contains("bundled OpenCollection format"), "{msg}");

    // Case 2: Explicit `bundled: true` without `items:`.
    std::fs::write(
        &manifest_path,
        "opencollection: 1.0.0\ninfo:\n  name: Flag Only\nbundled: true\n",
    )
    .unwrap();
    let flag_col = load_collection(&dir).expect("flag-only bundled root should load");
    let flag_bundled = flag_col
        .bundled_manifest
        .as_ref()
        .expect("bundled: true should be detected");
    assert_eq!(flag_bundled.line, Some(4));

    let _ = std::fs::remove_dir_all(&dir);
}
