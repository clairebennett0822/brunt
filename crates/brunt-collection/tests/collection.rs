//! Integration tests covering OpenCollection YAML collection loading,
//! multi-level auth/header/variable/script inheritance, environments, `brunt.yml`,
//! unknown-field warnings, and real-world `curl` command parsing.

use std::path::{Path, PathBuf};
use std::time::Duration;

use brunt_collection::{
    ActionPhase, ApiKeyPlacement, AuthConfig, CollectionError, HttpMethod, MultipartValue,
    ParamKind, RequestBody, ResolvedAuth, ScriptPhase, load_collection, load_request_file,
    parse_brunt_config_yaml, parse_curl, parse_environment_yaml, parse_request_yaml,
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
    assert_eq!(effective_headers[1].name, "X-Override-Me");
    assert_eq!(effective_headers[1].value, "from-login-request");
    assert_eq!(effective_headers[2].name, "Content-Type");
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
