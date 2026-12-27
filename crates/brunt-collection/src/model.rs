use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use crate::ParseWarning;

/// HTTP method supported by `brunt`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
    Custom(String),
}

impl HttpMethod {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
            Self::Head => "HEAD",
            Self::Options => "OPTIONS",
            Self::Custom(method) => method.as_str(),
        }
    }
}

impl fmt::Display for HttpMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for HttpMethod {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("HTTP method cannot be empty".to_owned());
        }
        if !trimmed.bytes().all(|b| b.is_ascii_graphic() && b != b' ') {
            return Err(format!("invalid HTTP method {trimmed:?}"));
        }
        Ok(match trimmed.to_ascii_uppercase().as_str() {
            "GET" => Self::Get,
            "POST" => Self::Post,
            "PUT" => Self::Put,
            "PATCH" => Self::Patch,
            "DELETE" => Self::Delete,
            "HEAD" => Self::Head,
            "OPTIONS" => Self::Options,
            upper => Self::Custom(upper.to_owned()),
        })
    }
}

/// Name/value pair used for headers and form-urlencoded fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyValue {
    pub name: String,
    pub value: String,
    pub disabled: bool,
}

impl KeyValue {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
            disabled: false,
        }
    }
}

/// Whether an HTTP parameter belongs to the query string or URL path template.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamKind {
    Query,
    Path,
}

/// Request parameter declared under `http.params`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub value: String,
    pub kind: ParamKind,
    pub disabled: bool,
}

/// Where an API key is placed on the outgoing request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiKeyPlacement {
    Header,
    Query,
}

/// Authentication configuration as written on a collection, folder, or request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum AuthConfig {
    /// Inherit authentication from the parent folder or collection root.
    Inherit,
    /// Explicitly send no authentication.
    #[default]
    None,
    Bearer {
        token: String,
    },
    Basic {
        username: String,
        password: String,
    },
    ApiKey {
        key: String,
        value: String,
        placement: ApiKeyPlacement,
    },
    /// Recognized OpenCollection auth type that v0.1 does not execute (e.g. `oauth2`, `awsv4`).
    Unsupported {
        auth_type: String,
        line: Option<usize>,
    },
}

/// Effective authentication after resolving folder and collection inheritance.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ResolvedAuth {
    #[default]
    None,
    Bearer {
        token: String,
    },
    Basic {
        username: String,
        password: String,
    },
    ApiKey {
        key: String,
        value: String,
        placement: ApiKeyPlacement,
    },
    Unsupported {
        auth_type: String,
        source_file: Option<PathBuf>,
        line: Option<usize>,
    },
}

/// Value of a single field in a `multipart/form-data` request body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MultipartValue {
    Text(String),
    Files(Vec<String>),
}

/// Field in a `multipart/form-data` body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultipartField {
    pub name: String,
    pub value: MultipartValue,
    pub disabled: bool,
}

/// Canonical request payload parsed from OpenCollection YAML or `curl`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum RequestBody {
    #[default]
    None,
    Json(String),
    Text(String),
    Xml(String),
    Sparql(String),
    /// Logical (unencoded) `application/x-www-form-urlencoded` fields;
    /// downstream plan compilation encodes names and values on the wire.
    FormUrlEncoded(Vec<KeyValue>),
    MultipartForm(Vec<MultipartField>),
    Unsupported {
        body_type: String,
        line: Option<usize>,
    },
}

/// Environment, collection, folder, or request variable definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    /// `None` when a secret variable omits its value from version control.
    pub value: Option<String>,
    pub secret: bool,
    pub disabled: bool,
}

/// Named environment loaded from `environments/*.yml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Environment {
    pub name: String,
    pub path: Option<PathBuf>,
    pub variables: Vec<Variable>,
}

/// Lifecycle phase for a declarative `runtime.actions` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionPhase {
    BeforeRequest,
    AfterResponse,
    Other(String),
}

/// Selector describing how a declarative action extracts data from a response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionSelector {
    pub expression: String,
    pub method: String,
}

/// Target variable updated by a declarative `set-variable` action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionVariable {
    pub name: String,
    pub scope: Option<String>,
}

/// Declarative runtime action under `runtime.actions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeAction {
    pub action_type: String,
    pub phase: ActionPhase,
    pub selector: Option<ActionSelector>,
    pub variable: Option<ActionVariable>,
    pub value: Option<String>,
    pub disabled: bool,
    pub source_file: Option<PathBuf>,
    pub line: Option<usize>,
}

/// Declarative response assertion under `runtime.assertions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assertion {
    pub expression: String,
    pub operator: String,
    pub value: String,
    pub disabled: bool,
    pub line: Option<usize>,
}

/// Lifecycle phase of an embedded JavaScript script block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptPhase {
    BeforeRequest,
    AfterResponse,
    Tests,
    Other(String),
}

/// Embedded script block under `runtime.scripts` or folder/collection `request.scripts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    pub phase: ScriptPhase,
    pub code: String,
    pub source_file: Option<PathBuf>,
    pub line: Option<usize>,
}

/// Runtime metadata attached to a request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeSpec {
    pub variables: Vec<Variable>,
    pub actions: Vec<RuntimeAction>,
    pub assertions: Vec<Assertion>,
    pub scripts: Vec<Script>,
}

/// Per-request transport settings parsed from `settings:` or `curl` flags.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestSettings {
    pub encode_url: Option<bool>,
    pub timeout_ms: Option<u64>,
    pub follow_redirects: Option<bool>,
    pub max_redirects: Option<usize>,
    pub forward_authorization_header: Option<bool>,
}

/// Canonical request definition shared across OpenCollection YAML and `curl` inputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestSpec {
    pub name: String,
    pub method: HttpMethod,
    pub url: String,
    pub headers: Vec<KeyValue>,
    pub params: Vec<Param>,
    /// Raw auth setting declared on this request (`Inherit`, `None`, `Bearer`, etc.).
    pub auth: AuthConfig,
    /// Effective auth after resolving folder and collection inheritance.
    pub effective_auth: ResolvedAuth,
    pub body: RequestBody,
    pub runtime: RuntimeSpec,
    pub settings: RequestSettings,
    pub tags: Vec<String>,
    pub seq: Option<u64>,
    pub source_path: Option<PathBuf>,
    /// Headers inherited from the collection root and ancestor folders
    /// (merged outermost to innermost).
    pub inherited_headers: Vec<KeyValue>,
    /// Variables inherited from the collection root and ancestor folders (outermost first).
    pub inherited_variables: Vec<Variable>,
    /// Scripts inherited from the collection root and ancestor folders (outermost first).
    pub inherited_scripts: Vec<Script>,
    /// Declarative actions inherited from the collection root and ancestor folders.
    pub inherited_actions: Vec<RuntimeAction>,
}

impl RequestSpec {
    /// Creates a minimal request with no headers, body, auth, or runtime metadata.
    pub fn new(name: impl Into<String>, method: HttpMethod, url: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            method,
            url: url.into(),
            headers: Vec::new(),
            params: Vec::new(),
            auth: AuthConfig::None,
            effective_auth: ResolvedAuth::None,
            body: RequestBody::None,
            runtime: RuntimeSpec::default(),
            settings: RequestSettings::default(),
            tags: Vec::new(),
            seq: None,
            source_path: None,
            inherited_headers: Vec::new(),
            inherited_variables: Vec::new(),
            inherited_scripts: Vec::new(),
            inherited_actions: Vec::new(),
        }
    }

    /// Returns active (non-disabled) headers after merging request headers over
    /// inherited collection/folder headers.
    ///
    /// Headers declared on a more specific scope override inherited headers with
    /// the same case-insensitive name, while repeated headers declared within the
    /// same scope are preserved in declaration order.
    pub fn effective_headers(&self) -> Vec<KeyValue> {
        let mut merged: Vec<KeyValue> = self
            .inherited_headers
            .iter()
            .filter(|h| !h.disabled)
            .cloned()
            .collect();
        merge_header_scope(&mut merged, &self.headers);
        merged
    }
}

/// Applies one scope's active headers on top of `base`: any header name declared
/// in `scope` replaces matching case-insensitive entries from outer scopes, while
/// repeated headers within `scope` are all kept in order.
pub(crate) fn merge_header_scope(base: &mut Vec<KeyValue>, scope: &[KeyValue]) {
    let active: Vec<&KeyValue> = scope.iter().filter(|h| !h.disabled).collect();
    if active.is_empty() {
        return;
    }
    base.retain(|existing| {
        !active
            .iter()
            .any(|incoming| existing.name.eq_ignore_ascii_case(&incoming.name))
    });
    base.extend(active.into_iter().cloned());
}

/// Non-HTTP request item encountered in an OpenCollection directory (e.g. `graphql`, `grpc`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsupportedRequest {
    pub name: String,
    pub request_type: String,
    pub seq: Option<u64>,
    pub source_path: PathBuf,
    pub line: Option<usize>,
}

/// Per-file parse failure recorded by [`crate::load_collection`] without aborting
/// loading of the remaining valid files in the collection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidFile {
    pub path: PathBuf,
    pub line: Option<usize>,
    pub message: String,
}

/// Metadata recorded when `opencollection.yml` uses the single-file bundled layout
/// (`bundled: true` or top-level inline `items:`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundledManifest {
    pub path: PathBuf,
    pub line: Option<usize>,
}

/// Entry inside a collection or folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CollectionItem {
    Request(Box<RequestSpec>),
    UnsupportedRequest(UnsupportedRequest),
    Folder(Folder),
}

/// Folder node inside an OpenCollection hierarchy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub name: String,
    pub path: PathBuf,
    pub seq: Option<u64>,
    pub auth: AuthConfig,
    pub headers: Vec<KeyValue>,
    pub variables: Vec<Variable>,
    pub scripts: Vec<Script>,
    pub actions: Vec<RuntimeAction>,
    pub items: Vec<CollectionItem>,
}

/// Loaded OpenCollection workspace with resolved auth/header/variable inheritance,
/// environments, optional `brunt.yml` config, and non-fatal parse warnings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collection {
    pub name: String,
    pub version: Option<String>,
    pub spec_version: Option<String>,
    pub root: PathBuf,
    pub auth: AuthConfig,
    pub headers: Vec<KeyValue>,
    pub variables: Vec<Variable>,
    pub scripts: Vec<Script>,
    pub actions: Vec<RuntimeAction>,
    pub environments: BTreeMap<String, Environment>,
    pub items: Vec<CollectionItem>,
    pub brunt_config: Option<BruntConfig>,
    pub warnings: Vec<ParseWarning>,
    /// Files inside the collection that failed to parse as valid OpenCollection YAML.
    pub invalid_files: Vec<InvalidFile>,
    /// Non-`None` when `opencollection.yml` uses the single-file bundled layout.
    pub bundled_manifest: Option<BundledManifest>,
}

impl Collection {
    /// Returns all HTTP requests in deterministic depth-first (`seq`, name) order.
    pub fn requests(&self) -> Vec<&RequestSpec> {
        let mut out = Vec::new();
        collect_requests(&self.items, &mut out);
        out
    }

    /// Returns all non-HTTP requests encountered while loading the collection.
    pub fn unsupported_requests(&self) -> Vec<&UnsupportedRequest> {
        let mut out = Vec::new();
        collect_unsupported(&self.items, &mut out);
        out
    }

    /// Looks up an environment by exact name first, then case-insensitively.
    pub fn environment(&self, name: &str) -> Option<&Environment> {
        if let Some(env) = self.environments.get(name) {
            return Some(env);
        }
        self.environments
            .values()
            .find(|env| env.name.eq_ignore_ascii_case(name))
    }

    /// Finds a request by path relative to the collection root (or exact full path).
    pub fn find_request(&self, target: impl AsRef<Path>) -> Option<&RequestSpec> {
        let target = target.as_ref();
        let joined = self.root.join(target);
        self.requests().into_iter().find(|req| {
            let Some(source) = req.source_path.as_deref() else {
                return false;
            };
            source == target
                || source == joined
                || source.strip_prefix(&self.root).ok() == Some(target)
        })
    }

    /// Returns all per-file parse errors encountered while loading this collection.
    pub fn invalid_files(&self) -> &[InvalidFile] {
        &self.invalid_files
    }

    /// Finds a recorded parse error by path relative to the collection root (or exact full path).
    pub fn find_invalid_file(&self, target: impl AsRef<Path>) -> Option<&InvalidFile> {
        let target = target.as_ref();
        let joined = self.root.join(target);
        self.invalid_files.iter().find(|inv| {
            inv.path == target
                || inv.path == joined
                || inv.path.strip_prefix(&self.root).ok() == Some(target)
        })
    }
}

fn collect_requests<'a>(items: &'a [CollectionItem], out: &mut Vec<&'a RequestSpec>) {
    for item in items {
        match item {
            CollectionItem::Request(req) => out.push(req),
            CollectionItem::Folder(folder) => collect_requests(&folder.items, out),
            CollectionItem::UnsupportedRequest(_) => {}
        }
    }
}

fn collect_unsupported<'a>(items: &'a [CollectionItem], out: &mut Vec<&'a UnsupportedRequest>) {
    for item in items {
        match item {
            CollectionItem::UnsupportedRequest(req) => out.push(req),
            CollectionItem::Folder(folder) => collect_unsupported(&folder.items, out),
            CollectionItem::Request(_) => {}
        }
    }
}

/// Result of loading a single OpenCollection request file, including ancestor
/// collection environments and non-fatal warnings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedRequest {
    pub request: RequestSpec,
    pub collection_root: Option<PathBuf>,
    pub environments: BTreeMap<String, Environment>,
    pub brunt_config: Option<BruntConfig>,
    pub warnings: Vec<ParseWarning>,
}

impl LoadedRequest {
    /// Looks up an environment by exact name first, then case-insensitively.
    pub fn environment(&self, name: &str) -> Option<&Environment> {
        if let Some(env) = self.environments.get(name) {
            return Some(env);
        }
        self.environments
            .values()
            .find(|env| env.name.eq_ignore_ascii_case(name))
    }
}

/// Load profile declared under `scenarios.<name>.load` in `brunt.yml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadProfile {
    pub vus: Option<usize>,
    pub rate: Option<u64>,
    pub duration: Option<Duration>,
    pub warmup: Option<Duration>,
}

/// Multi-step load scenario declared in `brunt.yml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScenarioConfig {
    pub env: Option<String>,
    pub setup: Vec<PathBuf>,
    pub steps: Vec<PathBuf>,
    pub load: LoadProfile,
    pub fail_if: Vec<String>,
}

/// Optional `brunt.yml` load-testing configuration placed alongside an OpenCollection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BruntConfig {
    pub allow_hosts: Vec<String>,
    pub scenarios: BTreeMap<String, ScenarioConfig>,
}

/// Result of parsing a `curl` command string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCurl {
    pub request: RequestSpec,
    pub warnings: Vec<ParseWarning>,
}
