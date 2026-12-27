use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use brunt_collection::{
    ActionPhase, ApiKeyPlacement, Collection, Environment, LoadProfile, LoadedRequest,
    MultipartValue, ParamKind, RequestBody, RequestSpec, ResolvedAuth,
};
use brunt_http::{
    Bytes, HeaderMap, HeaderName, HeaderValue, HttpRequest, HttpResponse, Method, Url, header,
};
use serde_json::Value;

use crate::action::{ActionOutcome, CompiledAction, compile_declarative_action};
use crate::assertion::{AssertionResult, CompiledAssertion, compile_assertion};
use crate::dynamic::is_dynamic_var;
use crate::error::{
    CheckReport, Diagnostic, DiagnosticKind, PlanError, RequestCheck, RequestStatus,
};
use crate::script::translate_script;
use crate::template::{
    extract_placeholders, find_placeholder_line, render_template, render_template_partial,
};
use crate::vars::VarStore;

/// Options controlling environment selection, CLI variable overrides, and
/// `{{process.env.<NAME>}}` resolution during pre-flight checks and plan compilation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanOptions {
    /// Named environment from `environments/*.yml` to activate (overrides `scenario.env`).
    pub env_name: Option<String>,
    /// Extra variables supplied by the caller (e.g. CLI `--var key=value`).
    pub vars: BTreeMap<String, String>,
    /// Explicit process environment values checked before `std::env::var`.
    pub process_env: BTreeMap<String, String>,
    /// Whether `{{process.env.<NAME>}}` falls back to `std::env::var` (default: `true`).
    pub allow_os_env: bool,
}

impl Default for PlanOptions {
    fn default() -> Self {
        Self {
            env_name: None,
            vars: BTreeMap::new(),
            process_env: BTreeMap::new(),
            allow_os_env: true,
        }
    }
}

impl PlanOptions {
    pub fn with_env(mut self, env_name: impl Into<String>) -> Self {
        self.env_name = Some(env_name.into());
        self
    }

    pub fn with_var(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.vars.insert(name.into(), value.into());
        self
    }
}

/// Outcome of running post-response actions and assertions for one [`CompiledStep`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepOutcome {
    pub actions: Vec<ActionOutcome>,
    pub assertions: Vec<AssertionResult>,
}

impl StepOutcome {
    pub fn all_assertions_passed(&self) -> bool {
        self.assertions.iter().all(|a| a.passed)
    }

    pub fn failed_assertions(&self) -> Vec<&AssertionResult> {
        self.assertions.iter().filter(|a| !a.passed).collect()
    }
}

/// One validated, executable request step inside an [`ExecutionPlan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledStep {
    pub spec: RequestSpec,
    /// Collection and ancestor folder variables (lowest precedence).
    inherited_vars: Vec<(String, String)>,
    /// Request-level `runtime.variables` (override environment, overridden by CLI/runtime).
    request_vars: Vec<(String, String)>,
    /// Secret variable names declared on inherited or request scopes.
    step_secrets: Vec<String>,
    pub before_actions: Vec<CompiledAction>,
    pub after_actions: Vec<CompiledAction>,
    pub assertions: Vec<CompiledAssertion>,
    /// Number of Tier-2 `bru.setVar` / `bru.setEnvVar` statements lowered to native actions.
    pub lowered_scripts: usize,
}

impl CompiledStep {
    pub fn name(&self) -> &str {
        &self.spec.name
    }

    pub fn source_path(&self) -> Option<&Path> {
        self.spec.source_path.as_deref()
    }

    /// Runs `before-request` actions against the VU's variable store and materializes
    /// the resolved [`HttpRequest`] ready for [`brunt_http::Session::send`].
    pub fn prepare(
        &self,
        vu_vars: &mut VarStore,
    ) -> Result<(HttpRequest, Vec<ActionOutcome>), PlanError> {
        let outcomes = self.run_before_request(vu_vars)?;
        let request = self.render(vu_vars)?;
        Ok((request, outcomes))
    }

    /// Executes all `before-request` actions (declarative + lowered scripts), updating `vu_vars`.
    pub fn run_before_request(
        &self,
        vu_vars: &mut VarStore,
    ) -> Result<Vec<ActionOutcome>, PlanError> {
        let mut outcomes = Vec::with_capacity(self.before_actions.len());
        let mut merged = self.merged_vars(vu_vars);
        for action in &self.before_actions {
            let outcome = action.execute_before(&mut merged)?;
            if let Some(ref val) = outcome.value {
                vu_vars.set(outcome.variable.clone(), val.clone());
            }
            outcomes.push(outcome);
        }
        Ok(outcomes)
    }

    /// Compiles templates, path/query params, headers, auth, body, and per-request
    /// transport settings into a concrete [`brunt_http::HttpRequest`].
    pub fn render(&self, vu_vars: &VarStore) -> Result<HttpRequest, PlanError> {
        let vars = self.merged_vars(vu_vars);
        materialize_request(&self.spec, &vars)
    }

    /// Executes all `after-response` actions (updating `vu_vars`) and evaluates
    /// all declarative assertions against `response`.
    pub fn apply_response(&self, response: &HttpResponse, vu_vars: &mut VarStore) -> StepOutcome {
        let parsed_body: Option<Value> = if !response.body.is_empty() {
            serde_json::from_slice(&response.body).ok()
        } else {
            None
        };

        let mut merged = self.merged_vars(vu_vars);
        let mut action_outcomes = Vec::with_capacity(self.after_actions.len());
        for action in &self.after_actions {
            let outcome = action.execute_after(response, parsed_body.as_ref(), &mut merged);
            if let Some(ref val) = outcome.value {
                vu_vars.set(outcome.variable.clone(), val.clone());
            }
            action_outcomes.push(outcome);
        }

        let mut assertion_results = Vec::with_capacity(self.assertions.len());
        for assertion in &self.assertions {
            assertion_results.push(assertion.evaluate(response, parsed_body.as_ref(), &merged));
        }

        StepOutcome {
            actions: action_outcomes,
            assertions: assertion_results,
        }
    }

    /// Attempts to resolve the target host statically from `initial_vars` (useful for
    /// `--allow-host` pre-flight checks).
    ///
    /// Resolves statically known variables even when later path/query placeholders
    /// (such as `{{userId}}`) are populated by an earlier step, while returning `None`
    /// if the scheme or authority itself depends on a dynamic variable.
    pub fn static_host(&self, initial_vars: &VarStore) -> Option<String> {
        let mut vars = self.merged_vars(initial_vars);
        for action in &self.before_actions {
            let _ = action.execute_before(&mut vars);
        }
        let partial = render_template_partial(&self.spec.url, &vars).ok()?;
        let scheme_end = partial.find("://")?;
        let scheme = &partial[..scheme_end];
        if scheme.contains("{{") {
            return None;
        }
        let after_scheme = &partial[scheme_end + 3..];
        let auth_end = after_scheme
            .find(['/', '?', '#'])
            .unwrap_or(after_scheme.len());
        let authority = &after_scheme[..auth_end];
        if authority.is_empty() || authority.contains("{{") {
            return None;
        }
        let url = Url::parse(&format!("{scheme}://{authority}/")).ok()?;
        url.host_str().map(str::to_owned)
    }

    /// Returns all unique populated secret values in scope for this step
    /// (covering environment, CLI, runtime, collection, folder, and request-level secrets).
    pub fn secret_values(&self, vu_vars: &VarStore) -> Vec<String> {
        let merged = self.merged_vars(vu_vars);
        let mut out = BTreeSet::new();
        for val in merged.secret_values() {
            out.insert(val.to_owned());
            if val.contains("{{") {
                if let Ok(rendered) = render_template(val, &merged) {
                    if !rendered.is_empty() {
                        out.insert(rendered);
                    }
                }
            }
        }
        out.into_iter().collect()
    }

    /// Layers variables in Bruno precedence order:
    /// `collection/folder < environment < request < CLI --var < runtime set-variable`,
    /// while preserving `process_env` and `allow_os_env` settings from `vu_vars`.
    fn merged_vars(&self, vu_vars: &VarStore) -> VarStore {
        let mut combined = vu_vars.clone();
        for secret in &self.step_secrets {
            combined.mark_secret(secret.clone());
        }
        for (k, v) in &self.inherited_vars {
            combined.set_default(k.clone(), v.clone());
        }
        for (k, v) in &self.request_vars {
            if !vu_vars.has_override(k) {
                combined.set_request_var(k.clone(), v.clone());
            }
        }
        combined
    }
}

/// Compiled execution plan ready for either single-request `brunt send` or
/// multi-VU `brunt load` execution.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecutionPlan {
    /// Steps executed once per virtual user before measured iterations (excluded from stats).
    pub setup: Vec<CompiledStep>,
    /// Measured request steps executed in sequence by each virtual user.
    pub steps: Vec<CompiledStep>,
    /// Initial per-VU variable state cloned for each virtual user so VUs stay isolated.
    pub initial_vars: VarStore,
    pub env_name: Option<String>,
    pub allow_hosts: Vec<String>,
    pub load: Option<LoadProfile>,
    pub fail_if: Vec<String>,
    pub warnings: Vec<Diagnostic>,
}

impl ExecutionPlan {
    /// Creates an isolated [`VarStore`] clone for a single virtual user.
    pub fn new_vu_state(&self) -> VarStore {
        self.initial_vars.clone()
    }

    /// Returns unique target hostnames that can be resolved statically across `setup` and `steps`.
    pub fn target_hosts(&self) -> Vec<String> {
        let mut hosts = BTreeSet::new();
        for step in self.setup.iter().chain(self.steps.iter()) {
            if let Some(host) = step.static_host(&self.initial_vars) {
                hosts.insert(host);
            }
        }
        hosts.into_iter().collect()
    }

    /// Returns all unique populated secret values across `vu_vars` and every
    /// compiled step (collection, folder, environment, request, CLI, and runtime).
    pub fn secret_values(&self, vu_vars: &VarStore) -> Vec<String> {
        let mut out = BTreeSet::new();
        for val in vu_vars.secret_values() {
            out.insert(val.to_owned());
        }
        for step in self.setup.iter().chain(self.steps.iter()) {
            for val in step.secret_values(vu_vars) {
                out.insert(val);
            }
        }
        out.into_iter().collect()
    }
}

// ---------------------------------------------------------------------------
// Public pre-flight check APIs (`brunt check`)
// ---------------------------------------------------------------------------

/// Validates a single [`RequestSpec`] with an optional active [`Environment`].
pub fn check_request(
    request: &RequestSpec,
    env: Option<&Environment>,
    options: &PlanOptions,
) -> RequestCheck {
    let mut base_vars = build_base_vars(env, options);
    let mut produced = BTreeSet::new();
    let (_, check) = compile_and_check_step(request, &mut base_vars, &mut produced, false);
    check
}

/// Validates a single [`LoadedRequest`] (including its enclosing collection's environments).
pub fn check_loaded_request(loaded: &LoadedRequest, options: &PlanOptions) -> CheckReport {
    let mut report = CheckReport::default();
    push_parse_warnings(&loaded.warnings, &mut report.global_diagnostics);

    let env = match resolve_environment_from_map(
        &loaded.environments,
        options.env_name.as_deref(),
        loaded.request.source_path.as_deref(),
    ) {
        Ok(env) => env,
        Err(diag) => {
            report.global_diagnostics.push(diag);
            return report;
        }
    };

    report
        .requests
        .push(check_request(&loaded.request, env, options));
    report
}

/// Validates every request in a [`Collection`] without stopping on the first failure,
/// reporting both loadable and unsupported requests with exact file paths and line numbers.
pub fn check_collection(collection: &Collection, options: &PlanOptions) -> CheckReport {
    let mut report = CheckReport::default();
    push_parse_warnings(&collection.warnings, &mut report.global_diagnostics);

    if let Some(bundled) = &collection.bundled_manifest {
        report
            .global_diagnostics
            .push(bundled_manifest_diagnostic(bundled));
    }

    let env = match resolve_environment_from_map(
        &collection.environments,
        options.env_name.as_deref(),
        Some(&collection.root),
    ) {
        Ok(env) => env,
        Err(diag) => {
            report.global_diagnostics.push(diag);
            return report;
        }
    };

    for inv in collection.invalid_files() {
        let name = inv
            .path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("invalid-file")
            .to_owned();
        report.requests.push(RequestCheck {
            name,
            source_path: Some(inv.path.clone()),
            status: RequestStatus::Unsupported,
            lowered_scripts: 0,
            diagnostics: vec![Diagnostic::error(
                DiagnosticKind::ParseError,
                Some(&inv.path),
                inv.line,
                inv.message.clone(),
            )],
        });
    }

    for unsup in collection.unsupported_requests() {
        report.requests.push(RequestCheck {
            name: unsup.name.clone(),
            source_path: Some(unsup.source_path.clone()),
            status: RequestStatus::Unsupported,
            lowered_scripts: 0,
            diagnostics: vec![Diagnostic::error(
                DiagnosticKind::UnsupportedRequestType,
                Some(&unsup.source_path),
                unsup.line,
                format!(
                    "unsupported request type `{}` (only `http` requests are supported)",
                    unsup.request_type
                ),
            )],
        });
    }

    let mut produced = BTreeSet::new();
    for request in collection.requests() {
        let mut base_vars = build_base_vars(env, options);
        let (_, check) = compile_and_check_step(request, &mut base_vars, &mut produced, true);
        report.requests.push(check);
    }

    if report.requests.is_empty() && report.errors().is_empty() {
        report
            .global_diagnostics
            .push(empty_collection_diagnostic(&collection.root));
    }

    report
}

/// Validates a named scenario from `brunt.yml` inside `collection`.
pub fn check_scenario(
    collection: &Collection,
    scenario_name: &str,
    options: &PlanOptions,
) -> CheckReport {
    compile_scenario_inner(collection, scenario_name, options).1
}

// ---------------------------------------------------------------------------
// Public plan compilation APIs (`brunt send`, `brunt load`)
// ---------------------------------------------------------------------------

/// Compiles a single [`RequestSpec`] into an [`ExecutionPlan`], failing fast on
/// any unsupported feature or missing variable.
pub fn compile_request(
    request: &RequestSpec,
    env: Option<&Environment>,
    options: &PlanOptions,
) -> Result<ExecutionPlan, PlanError> {
    let mut base_vars = build_base_vars(env, options);
    let mut produced = BTreeSet::new();
    let (step, check) = compile_and_check_step(request, &mut base_vars, &mut produced, false);
    let errors: Vec<Diagnostic> = check
        .diagnostics
        .iter()
        .filter(|d| d.is_error())
        .cloned()
        .collect();
    if !errors.is_empty() {
        return Err(PlanError::PreFlightFailed(errors));
    }
    let warnings = check
        .diagnostics
        .into_iter()
        .filter(|d| !d.is_error())
        .collect();
    let step = step.expect("step must exist when no error diagnostics were emitted");
    for secret in &step.step_secrets {
        base_vars.mark_secret(secret.clone());
    }
    Ok(ExecutionPlan {
        setup: Vec::new(),
        steps: vec![step],
        initial_vars: base_vars,
        env_name: env.map(|e| e.name.clone()),
        allow_hosts: Vec::new(),
        load: None,
        fail_if: Vec::new(),
        warnings,
    })
}

/// Compiles a [`LoadedRequest`] (resolving its optional `--env` against the enclosing
/// collection's environments) into an [`ExecutionPlan`].
pub fn compile_loaded_request(
    loaded: &LoadedRequest,
    options: &PlanOptions,
) -> Result<ExecutionPlan, PlanError> {
    let env = resolve_environment_from_map(
        &loaded.environments,
        options.env_name.as_deref(),
        loaded.request.source_path.as_deref(),
    )
    .map_err(|diag| PlanError::PreFlightFailed(vec![diag]))?;

    let mut plan = compile_request(&loaded.request, env, options)?;
    if let Some(cfg) = &loaded.brunt_config {
        plan.allow_hosts = cfg.allow_hosts.clone();
    }
    push_parse_warnings(&loaded.warnings, &mut plan.warnings);
    Ok(plan)
}

/// Compiles every HTTP request in `collection` into an [`ExecutionPlan`], failing fast
/// if the collection contains unsupported requests, unsupported scripts/auth/body,
/// or missing variables.
pub fn compile_collection(
    collection: &Collection,
    options: &PlanOptions,
) -> Result<ExecutionPlan, PlanError> {
    let mut global_warnings = Vec::new();
    push_parse_warnings(&collection.warnings, &mut global_warnings);

    let env = resolve_environment_from_map(
        &collection.environments,
        options.env_name.as_deref(),
        Some(&collection.root),
    )
    .map_err(|diag| PlanError::PreFlightFailed(vec![diag]))?;

    let mut errors = Vec::new();
    if let Some(bundled) = &collection.bundled_manifest {
        errors.push(bundled_manifest_diagnostic(bundled));
    }
    for inv in collection.invalid_files() {
        errors.push(Diagnostic::error(
            DiagnosticKind::ParseError,
            Some(&inv.path),
            inv.line,
            inv.message.clone(),
        ));
    }
    for unsup in collection.unsupported_requests() {
        errors.push(Diagnostic::error(
            DiagnosticKind::UnsupportedRequestType,
            Some(&unsup.source_path),
            unsup.line,
            format!(
                "unsupported request type `{}` (only `http` requests are supported)",
                unsup.request_type
            ),
        ));
    }

    let base_vars = build_base_vars(env, options);
    let mut produced = BTreeSet::new();
    let mut steps = Vec::new();

    for request in collection.requests() {
        let mut step_base = base_vars.clone();
        let (step, check) = compile_and_check_step(request, &mut step_base, &mut produced, true);
        for diag in check.diagnostics {
            if diag.is_error() {
                errors.push(diag);
            } else {
                global_warnings.push(diag);
            }
        }
        if let Some(step) = step {
            steps.push(step);
        }
    }

    if steps.is_empty() && errors.is_empty() {
        errors.push(empty_collection_diagnostic(&collection.root));
    }

    if !errors.is_empty() {
        return Err(PlanError::PreFlightFailed(errors));
    }

    let mut initial_vars = base_vars;
    for step in &steps {
        for secret in &step.step_secrets {
            initial_vars.mark_secret(secret.clone());
        }
    }

    Ok(ExecutionPlan {
        setup: Vec::new(),
        steps,
        initial_vars,
        env_name: env.map(|e| e.name.clone()),
        allow_hosts: collection
            .brunt_config
            .as_ref()
            .map(|c| c.allow_hosts.clone())
            .unwrap_or_default(),
        load: None,
        fail_if: Vec::new(),
        warnings: global_warnings,
    })
}

/// Compiles a named scenario declared in `brunt.yml` (resolving `setup` and `steps`
/// against `collection` and propagating variables produced by earlier steps).
pub fn compile_scenario(
    collection: &Collection,
    scenario_name: &str,
    options: &PlanOptions,
) -> Result<ExecutionPlan, PlanError> {
    let (plan, report) = compile_scenario_inner(collection, scenario_name, options);
    let errors: Vec<Diagnostic> = report.errors().into_iter().cloned().collect();
    if !errors.is_empty() {
        return Err(PlanError::PreFlightFailed(errors));
    }
    Ok(plan.expect("scenario plan must exist when no error diagnostics were emitted"))
}

fn compile_scenario_inner(
    collection: &Collection,
    scenario_name: &str,
    options: &PlanOptions,
) -> (Option<ExecutionPlan>, CheckReport) {
    let mut report = CheckReport::default();
    push_parse_warnings(&collection.warnings, &mut report.global_diagnostics);

    if let Some(bundled) = &collection.bundled_manifest {
        report
            .global_diagnostics
            .push(bundled_manifest_diagnostic(bundled));
        return (None, report);
    }

    let brunt_yml = collection.root.join("brunt.yml");
    let Some(cfg) = collection.brunt_config.as_ref() else {
        report.global_diagnostics.push(Diagnostic::error(
            DiagnosticKind::MissingScenario,
            Some(&brunt_yml),
            None,
            format!(
                "no `brunt.yml` found in collection; cannot resolve scenario `{scenario_name}`"
            ),
        ));
        return (None, report);
    };
    let Some(scenario) = cfg.scenarios.get(scenario_name) else {
        let available: Vec<&str> = cfg.scenarios.keys().map(String::as_str).collect();
        report.global_diagnostics.push(Diagnostic::error(
            DiagnosticKind::MissingScenario,
            Some(&brunt_yml),
            None,
            format!(
                "scenario `{scenario_name}` not found in `brunt.yml` (available: {})",
                if available.is_empty() {
                    "none".to_owned()
                } else {
                    available.join(", ")
                }
            ),
        ));
        return (None, report);
    };

    let effective_env_name = options.env_name.as_deref().or(scenario.env.as_deref());
    let env = match resolve_environment_from_map(
        &collection.environments,
        effective_env_name,
        Some(&brunt_yml),
    ) {
        Ok(env) => env,
        Err(diag) => {
            report.global_diagnostics.push(diag);
            return (None, report);
        }
    };

    let base_vars = build_base_vars(env, options);
    let mut produced = BTreeSet::new();
    let mut compiled_setup = Vec::new();
    let mut compiled_steps = Vec::new();

    for path in &scenario.setup {
        match collection.find_request(path) {
            Some(req) => {
                let mut step_base = base_vars.clone();
                let (step, check) =
                    compile_and_check_step(req, &mut step_base, &mut produced, true);
                report.requests.push(check);
                if let Some(step) = step {
                    compiled_setup.push(step);
                }
            }
            None => {
                if let Some(inv) = collection.find_invalid_file(path) {
                    report.global_diagnostics.push(Diagnostic::error(
                        DiagnosticKind::ParseError,
                        Some(&inv.path),
                        inv.line,
                        inv.message.clone(),
                    ));
                } else {
                    report.global_diagnostics.push(Diagnostic::error(
                        DiagnosticKind::MissingScenarioStep,
                        Some(&brunt_yml),
                        None,
                        format!(
                            "scenario `{scenario_name}` setup request `{}` not found in collection",
                            path.display()
                        ),
                    ));
                }
            }
        }
    }

    for path in &scenario.steps {
        match collection.find_request(path) {
            Some(req) => {
                let mut step_base = base_vars.clone();
                let (step, check) =
                    compile_and_check_step(req, &mut step_base, &mut produced, true);
                report.requests.push(check);
                if let Some(step) = step {
                    compiled_steps.push(step);
                }
            }
            None => {
                if let Some(inv) = collection.find_invalid_file(path) {
                    report.global_diagnostics.push(Diagnostic::error(
                        DiagnosticKind::ParseError,
                        Some(&inv.path),
                        inv.line,
                        inv.message.clone(),
                    ));
                } else {
                    report.global_diagnostics.push(Diagnostic::error(
                        DiagnosticKind::MissingScenarioStep,
                        Some(&brunt_yml),
                        None,
                        format!(
                            "scenario `{scenario_name}` step request `{}` not found in collection",
                            path.display()
                        ),
                    ));
                }
            }
        }
    }

    if !report.is_ok() {
        return (None, report);
    }

    let mut initial_vars = base_vars;
    for step in compiled_setup.iter().chain(compiled_steps.iter()) {
        for secret in &step.step_secrets {
            initial_vars.mark_secret(secret.clone());
        }
    }

    let warnings = report.warnings().into_iter().cloned().collect();
    let plan = ExecutionPlan {
        setup: compiled_setup,
        steps: compiled_steps,
        initial_vars,
        env_name: env.map(|e| e.name.clone()),
        allow_hosts: cfg.allow_hosts.clone(),
        load: Some(scenario.load.clone()),
        fail_if: scenario.fail_if.clone(),
        warnings,
    };
    (Some(plan), report)
}

// ---------------------------------------------------------------------------
// Core step validation & compilation
// ---------------------------------------------------------------------------

fn compile_and_check_step(
    request: &RequestSpec,
    base_vars: &mut VarStore,
    produced_vars: &mut BTreeSet<String>,
    propagate_produced: bool,
) -> (Option<CompiledStep>, RequestCheck) {
    let file = request.source_path.as_deref();
    let mut diagnostics = Vec::new();

    // 1. Validate HTTP method.
    if Method::from_bytes(request.method.as_str().as_bytes()).is_err() {
        diagnostics.push(Diagnostic::error(
            DiagnosticKind::InvalidMethod,
            file,
            None,
            format!("invalid HTTP method `{}`", request.method),
        ));
    }

    // 2. Validate effective auth (fail fast on unsupported auth like oauth2/awsv4).
    if let ResolvedAuth::Unsupported {
        auth_type,
        source_file,
        line,
    } = &request.effective_auth
    {
        diagnostics.push(Diagnostic::error(
            DiagnosticKind::UnsupportedAuth,
            source_file.as_deref().or(file),
            *line,
            format!(
                "unsupported auth type `{auth_type}` (supported: `none`, `bearer`, `basic`, `apikey`)"
            ),
        ));
    }

    // 3. Validate request body type (fail fast on unsupported body types).
    if let RequestBody::Unsupported { body_type, line } = &request.body {
        diagnostics.push(Diagnostic::error(
            DiagnosticKind::UnsupportedBody,
            file,
            *line,
            format!("unsupported request body type `{body_type}`"),
        ));
    }

    // 4. Compile declarative actions (inherited + request).
    let mut before_actions = Vec::new();
    let mut after_actions = Vec::new();
    for action in request
        .inherited_actions
        .iter()
        .chain(request.runtime.actions.iter())
    {
        match compile_declarative_action(action, file) {
            Ok(Some(compiled)) => match compiled.phase {
                ActionPhase::BeforeRequest => before_actions.push(compiled),
                ActionPhase::AfterResponse | ActionPhase::Other(_) => after_actions.push(compiled),
            },
            Ok(None) => {}
            Err(diag) => diagnostics.push(diag),
        }
    }

    // 5. Translate Tier-2 scripts (inherited + request), failing fast on Tier-3 unsupported JS.
    let mut lowered_scripts = 0usize;
    for script in request
        .inherited_scripts
        .iter()
        .chain(request.runtime.scripts.iter())
    {
        match translate_script(script, file) {
            Ok(lowered) => {
                lowered_scripts += lowered.len();
                for compiled in lowered {
                    match compiled.phase {
                        ActionPhase::BeforeRequest => before_actions.push(compiled),
                        ActionPhase::AfterResponse | ActionPhase::Other(_) => {
                            after_actions.push(compiled);
                        }
                    }
                }
            }
            Err(script_diags) => diagnostics.extend(script_diags),
        }
    }

    // 6. Compile declarative assertions.
    let mut assertions = Vec::new();
    for assertion in &request.runtime.assertions {
        match compile_assertion(assertion, file) {
            Ok(Some(compiled)) => assertions.push(compiled),
            Ok(None) => {}
            Err(diag) => diagnostics.push(diag),
        }
    }

    // 7. Build step-local variable layers and check variable references + cycles.
    // Precedence: collection/folder < environment < request < CLI --var < runtime set-variable.
    let mut inherited_map: BTreeMap<String, String> = BTreeMap::new();
    let mut step_secrets: BTreeSet<String> = BTreeSet::new();
    for var in &request.inherited_variables {
        if var.disabled || var.name.is_empty() {
            continue;
        }
        if var.secret {
            step_secrets.insert(var.name.clone());
        }
        if let Some(val) = &var.value {
            inherited_map.insert(var.name.clone(), val.clone());
        }
    }
    let mut request_map: BTreeMap<String, String> = BTreeMap::new();
    for var in &request.runtime.variables {
        if var.disabled || var.name.is_empty() {
            continue;
        }
        if var.secret {
            step_secrets.insert(var.name.clone());
        }
        if let Some(val) = &var.value {
            request_map.insert(var.name.clone(), val.clone());
        }
    }

    let mut combined = base_vars.clone();
    for secret in &step_secrets {
        combined.mark_secret(secret.clone());
    }
    for (k, v) in &inherited_map {
        combined.set_default(k.clone(), v.clone());
    }
    for (k, v) in &request_map {
        if !base_vars.has_override(k) {
            combined.set_request_var(k.clone(), v.clone());
        }
    }

    // Variables produced by `before-request` actions on THIS step are available for this step's templates.
    let mut available_dynamic = produced_vars.clone();
    for action in &before_actions {
        for var_name in action.referenced_vars() {
            validate_var_ref(
                &var_name,
                &combined,
                &available_dynamic,
                action.source_file.as_deref().or(file),
                action.line,
                &mut diagnostics,
            );
        }
        available_dynamic.insert(action.target_var.clone());
    }

    // Check all placeholders in URL, params, headers, auth, body.
    let mut reported_missing: BTreeSet<String> = BTreeSet::new();
    let mut check_template = |tmpl: &str, explicit_line: Option<usize>| {
        for var_name in extract_placeholders(tmpl) {
            if !reported_missing.contains(&var_name) {
                let before_len = diagnostics.len();
                validate_var_ref(
                    &var_name,
                    &combined,
                    &available_dynamic,
                    file,
                    explicit_line,
                    &mut diagnostics,
                );
                if diagnostics.len() > before_len {
                    reported_missing.insert(var_name);
                }
            }
        }
    };

    check_template(&request.url, None);
    for param in request.params.iter().filter(|p| !p.disabled) {
        check_template(&param.name, None);
        check_template(&param.value, None);
    }
    for header in request.effective_headers() {
        check_template(&header.name, None);
        check_template(&header.value, None);
    }
    match &request.effective_auth {
        ResolvedAuth::Bearer { token } => check_template(token, None),
        ResolvedAuth::Basic { username, password } => {
            check_template(username, None);
            check_template(password, None);
        }
        ResolvedAuth::ApiKey { key, value, .. } => {
            check_template(key, None);
            check_template(value, None);
        }
        ResolvedAuth::None | ResolvedAuth::Unsupported { .. } => {}
    }
    match &request.body {
        RequestBody::Json(s)
        | RequestBody::Text(s)
        | RequestBody::Xml(s)
        | RequestBody::Sparql(s) => check_template(s, None),
        RequestBody::FormUrlEncoded(fields) => {
            for field in fields.iter().filter(|f| !f.disabled) {
                check_template(&field.name, None);
                check_template(&field.value, None);
            }
        }
        RequestBody::MultipartForm(fields) => {
            let mut missing_files = Vec::new();
            for field in fields.iter().filter(|f| !f.disabled) {
                check_template(&field.name, None);
                match &field.value {
                    MultipartValue::Text(t) => check_template(t, None),
                    MultipartValue::Files(paths) => {
                        for p in paths {
                            check_template(p, None);
                            if !p.contains("{{") {
                                let resolved = resolve_multipart_path(p, file);
                                if !resolved.is_file() {
                                    missing_files.push(p.clone());
                                }
                            }
                        }
                    }
                }
            }
            drop(check_template);
            for p in missing_files {
                diagnostics.push(Diagnostic::warning(
                    DiagnosticKind::MissingMultipartFile,
                    file,
                    None,
                    format!("multipart file `{p}` does not exist on disk (will fail when sending)"),
                ));
            }
        }
        RequestBody::None | RequestBody::Unsupported { .. } => {}
    }

    // Check templates in `after-response` actions and assertions (including vars produced by after-response actions).
    let mut after_dynamic = available_dynamic.clone();
    for action in &after_actions {
        for var_name in action.referenced_vars() {
            validate_var_ref(
                &var_name,
                &combined,
                &after_dynamic,
                action.source_file.as_deref().or(file),
                action.line,
                &mut diagnostics,
            );
        }
        after_dynamic.insert(action.target_var.clone());
    }
    for assertion in &assertions {
        for var_name in assertion.referenced_vars() {
            validate_var_ref(
                &var_name,
                &combined,
                &after_dynamic,
                file,
                assertion.line,
                &mut diagnostics,
            );
        }
    }

    // 8. Validate static URL & headers if no dynamic variables are involved yet.
    if diagnostics.iter().all(|d| !d.is_error()) {
        let url_vars = extract_placeholders(&request.url);
        let url_fully_static = url_vars
            .iter()
            .all(|v| !available_dynamic.contains(v) && !is_dynamic_var(v));
        if url_fully_static {
            if let Ok(rendered_url) = render_template(&request.url, &combined) {
                let substituted = apply_path_params(&rendered_url, request, &combined);
                if let Ok(final_url) = substituted {
                    if let Err(err) = validate_http_url(&final_url) {
                        diagnostics.push(Diagnostic::error(
                            DiagnosticKind::InvalidUrl,
                            file,
                            None,
                            format!("invalid request URL `{final_url}`: {err}"),
                        ));
                    }
                }
            }
        }

        for hdr in request.effective_headers() {
            if !hdr.name.contains("{{") && HeaderName::from_bytes(hdr.name.as_bytes()).is_err() {
                diagnostics.push(Diagnostic::error(
                    DiagnosticKind::InvalidHeader,
                    file,
                    None,
                    format!("invalid HTTP header name `{}`", hdr.name),
                ));
            }
        }
    }

    // Propagate variables produced by this step (both `before-request` and `after-response`)
    // so subsequent steps in the same scenario/collection know they will be populated.
    if propagate_produced {
        for action in before_actions.iter().chain(after_actions.iter()) {
            produced_vars.insert(action.target_var.clone());
        }
    }

    let has_errors = diagnostics.iter().any(|d| d.is_error());
    let status = if !has_errors {
        RequestStatus::Loadable
    } else if diagnostics.iter().filter(|d| d.is_error()).all(|d| {
        matches!(
            d.kind,
            DiagnosticKind::MissingVariable | DiagnosticKind::MissingSecretVariable
        )
    }) {
        RequestStatus::MissingVariables
    } else {
        RequestStatus::Unsupported
    };

    let check = RequestCheck {
        name: request.name.clone(),
        source_path: request.source_path.clone(),
        status,
        lowered_scripts,
        diagnostics,
    };

    let step = if has_errors {
        None
    } else {
        Some(CompiledStep {
            spec: request.clone(),
            inherited_vars: inherited_map.into_iter().collect(),
            request_vars: request_map.into_iter().collect(),
            step_secrets: step_secrets.into_iter().collect(),
            before_actions,
            after_actions,
            assertions,
            lowered_scripts,
        })
    };

    // Keep `base_vars` untouched (already holds env + CLI); return `(step, check)`.
    let _ = base_vars;
    (step, check)
}

fn validate_var_ref(
    var_name: &str,
    vars: &VarStore,
    dynamic_vars: &BTreeSet<String>,
    file: Option<&Path>,
    explicit_line: Option<usize>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if dynamic_vars.contains(var_name) || is_dynamic_var(var_name) {
        return;
    }

    if vars.contains(var_name) {
        // Also verify chained references inside the variable's own value!
        let mut stack = vec![var_name.to_owned()];
        validate_chained_var(
            var_name,
            vars,
            dynamic_vars,
            file,
            explicit_line,
            &mut stack,
            diagnostics,
        );
        return;
    }

    let line = explicit_line.or_else(|| find_placeholder_line(file, var_name));
    if vars.is_unset_secret(var_name) {
        diagnostics.push(Diagnostic::error(
            DiagnosticKind::MissingSecretVariable,
            file,
            line,
            format!(
                "missing secret variable `{{{{{var_name}}}}}` (declared with `secret: true` and no value; provide it via `--var {var_name}=...` or a prior setup action)"
            ),
        ));
    } else if let Some(env_key) = var_name.strip_prefix("process.env.") {
        diagnostics.push(Diagnostic::error(
            DiagnosticKind::MissingVariable,
            file,
            line,
            format!(
                "missing process environment variable `{env_key}` referenced by `{{{{{var_name}}}}}`"
            ),
        ));
    } else if var_name.starts_with('$') {
        diagnostics.push(Diagnostic::error(
            DiagnosticKind::UnsupportedDynamicVariable,
            file,
            line,
            format!("unsupported dynamic variable `{{{{{var_name}}}}}`"),
        ));
    } else {
        diagnostics.push(Diagnostic::error(
            DiagnosticKind::MissingVariable,
            file,
            line,
            format!("missing variable `{{{{{var_name}}}}}`"),
        ));
    }
}

fn validate_chained_var(
    var_name: &str,
    vars: &VarStore,
    dynamic_vars: &BTreeSet<String>,
    file: Option<&Path>,
    explicit_line: Option<usize>,
    stack: &mut Vec<String>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let Some(raw) = vars.get(var_name) else {
        return;
    };
    if !raw.contains("{{") {
        return;
    }
    for nested in extract_placeholders(&raw) {
        if stack.iter().any(|s| s == &nested) || stack.len() >= 16 {
            let line = explicit_line.or_else(|| find_placeholder_line(file, var_name));
            diagnostics.push(Diagnostic::error(
                DiagnosticKind::VariableCycle,
                file,
                line,
                format!("cyclic variable reference involving `{{{{{nested}}}}}`"),
            ));
            continue;
        }
        if dynamic_vars.contains(&nested) || is_dynamic_var(&nested) {
            continue;
        }
        if !vars.contains(&nested) {
            let line = explicit_line.or_else(|| find_placeholder_line(file, var_name));
            if vars.is_unset_secret(&nested) {
                diagnostics.push(Diagnostic::error(
                    DiagnosticKind::MissingSecretVariable,
                    file,
                    line,
                    format!(
                        "missing secret variable `{{{{{nested}}}}}` referenced by variable `{{{{{var_name}}}}}`"
                    ),
                ));
            } else if nested.starts_with('$') {
                diagnostics.push(Diagnostic::error(
                    DiagnosticKind::UnsupportedDynamicVariable,
                    file,
                    line,
                    format!(
                        "unsupported dynamic variable `{{{{{nested}}}}}` referenced by variable `{{{{{var_name}}}}}`"
                    ),
                ));
            } else {
                diagnostics.push(Diagnostic::error(
                    DiagnosticKind::MissingVariable,
                    file,
                    line,
                    format!(
                        "missing variable `{{{{{nested}}}}}` referenced by variable `{{{{{var_name}}}}}`"
                    ),
                ));
            }
            continue;
        }
        stack.push(nested.clone());
        validate_chained_var(
            &nested,
            vars,
            dynamic_vars,
            file,
            explicit_line,
            stack,
            diagnostics,
        );
        stack.pop();
    }
}

fn build_base_vars(env: Option<&Environment>, options: &PlanOptions) -> VarStore {
    let mut store =
        VarStore::new().with_process_env(options.process_env.clone(), options.allow_os_env);
    if let Some(env) = env {
        store.apply_variables(&env.variables);
    }
    for (k, v) in &options.vars {
        store.set(k.clone(), v.clone());
    }
    store
}

fn resolve_environment_from_map<'a>(
    envs: &'a BTreeMap<String, Environment>,
    requested: Option<&str>,
    context_file: Option<&Path>,
) -> Result<Option<&'a Environment>, Diagnostic> {
    let Some(name) = requested else {
        return Ok(None);
    };
    if let Some(env) = envs.get(name) {
        return Ok(Some(env));
    }
    if let Some(env) = envs
        .values()
        .find(|env| env.name.eq_ignore_ascii_case(name))
    {
        return Ok(Some(env));
    }
    let available: Vec<&str> = envs.values().map(|e| e.name.as_str()).collect();
    Err(Diagnostic::error(
        DiagnosticKind::UnknownEnvironment,
        context_file,
        None,
        format!(
            "unknown environment `{name}` (available: {})",
            if available.is_empty() {
                "none".to_owned()
            } else {
                available.join(", ")
            }
        ),
    ))
}

fn push_parse_warnings(warnings: &[brunt_collection::ParseWarning], out: &mut Vec<Diagnostic>) {
    for w in warnings {
        out.push(Diagnostic::warning(
            DiagnosticKind::ParseWarning,
            w.file.as_deref(),
            w.line,
            w.message.clone(),
        ));
    }
}

fn bundled_manifest_diagnostic(bundled: &brunt_collection::BundledManifest) -> Diagnostic {
    Diagnostic::error(
        DiagnosticKind::UnsupportedFormat,
        Some(&bundled.path),
        bundled.line,
        "bundled OpenCollection format (`bundled: true` / inline `items:`) is not supported; export or open the collection as a directory of individual request YAML files",
    )
}

fn empty_collection_diagnostic(root: &Path) -> Diagnostic {
    Diagnostic::error(
        DiagnosticKind::EmptyCollection,
        Some(root),
        None,
        "no OpenCollection request files found in collection",
    )
}

// ---------------------------------------------------------------------------
// Request materialization (`RequestSpec` + `VarStore` -> `brunt_http::HttpRequest`)
// ---------------------------------------------------------------------------

fn materialize_request(spec: &RequestSpec, vars: &VarStore) -> Result<HttpRequest, PlanError> {
    let method = Method::from_bytes(spec.method.as_str().as_bytes()).map_err(|err| {
        PlanError::InvalidMethod {
            method: spec.method.to_string(),
            message: err.to_string(),
        }
    })?;

    // 1. URL templates + path params + query params + query API key.
    let rendered_url = render_template(&spec.url, vars)?;
    let url_with_path = apply_path_params(&rendered_url, spec, vars)?;
    let mut url = Url::parse(&url_with_path).map_err(|err| PlanError::InvalidUrl {
        url: url_with_path.clone(),
        message: err.to_string(),
    })?;
    validate_http_url(url.as_str()).map_err(|message| PlanError::InvalidUrl {
        url: url.as_str().to_owned(),
        message,
    })?;

    // Avoid duplicating query pairs when Bruno exports mirror enabled `type: query`
    // parameters into both `http.url` and `http.params`, while still appending distinct
    // pairs (e.g. `curl -G -d b=2 'https://example.com?a=1'`) and intentional duplicates
    // declared inside `http.params`.
    let mut unmatched_existing: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();

    let mut query_pairs: Vec<(String, String)> = Vec::new();
    for param in spec
        .params
        .iter()
        .filter(|p| !p.disabled && p.kind == ParamKind::Query)
    {
        let name = render_template(&param.name, vars)?;
        let value = render_template(&param.value, vars)?;
        if let Some(pos) = unmatched_existing
            .iter()
            .position(|(ek, ev)| ek == &name && ev == &value)
        {
            unmatched_existing.remove(pos);
        } else {
            query_pairs.push((name, value));
        }
    }
    if let ResolvedAuth::ApiKey {
        key,
        value,
        placement: ApiKeyPlacement::Query,
    } = &spec.effective_auth
    {
        let k = render_template(key, vars)?;
        let v = render_template(value, vars)?;
        query_pairs.push((k, v));
    }
    if !query_pairs.is_empty() {
        let mut qp = url.query_pairs_mut();
        for (k, v) in query_pairs {
            qp.append_pair(&k, &v);
        }
    }

    // 2. Effective headers (preserving same-scope repeated headers via `append`).
    let mut headers = HeaderMap::new();
    for hdr in spec.effective_headers() {
        let name_str = render_template(&hdr.name, vars)?;
        let val_str = render_template(&hdr.value, vars)?;
        let header_name = HeaderName::from_bytes(name_str.as_bytes()).map_err(|err| {
            PlanError::InvalidHeader {
                name: name_str.clone(),
                message: err.to_string(),
            }
        })?;
        let header_val =
            HeaderValue::from_str(&val_str).map_err(|err| PlanError::InvalidHeader {
                name: name_str,
                message: err.to_string(),
            })?;
        headers.append(header_name, header_val);
    }

    // 3. Apply auth headers (without overwriting explicit headers set on the request).
    match &spec.effective_auth {
        ResolvedAuth::Bearer { token } => {
            if !headers.contains_key(header::AUTHORIZATION) {
                let token = render_template(token, vars)?;
                let value = format!("Bearer {token}");
                let hv = HeaderValue::from_str(&value).map_err(|err| PlanError::InvalidHeader {
                    name: "Authorization".to_owned(),
                    message: err.to_string(),
                })?;
                headers.insert(header::AUTHORIZATION, hv);
            }
        }
        ResolvedAuth::Basic { username, password } => {
            if !headers.contains_key(header::AUTHORIZATION) {
                let user = render_template(username, vars)?;
                let pass = render_template(password, vars)?;
                let encoded = encode_base64(format!("{user}:{pass}").as_bytes());
                let value = format!("Basic {encoded}");
                let hv = HeaderValue::from_str(&value).map_err(|err| PlanError::InvalidHeader {
                    name: "Authorization".to_owned(),
                    message: err.to_string(),
                })?;
                headers.insert(header::AUTHORIZATION, hv);
            }
        }
        ResolvedAuth::ApiKey {
            key,
            value,
            placement: ApiKeyPlacement::Header,
        } => {
            let key_str = render_template(key, vars)?;
            let val_str = render_template(value, vars)?;
            let header_name = HeaderName::from_bytes(key_str.as_bytes()).map_err(|err| {
                PlanError::InvalidHeader {
                    name: key_str.clone(),
                    message: err.to_string(),
                }
            })?;
            if !headers.contains_key(&header_name) {
                let hv =
                    HeaderValue::from_str(&val_str).map_err(|err| PlanError::InvalidHeader {
                        name: key_str,
                        message: err.to_string(),
                    })?;
                headers.insert(header_name, hv);
            }
        }
        ResolvedAuth::ApiKey {
            placement: ApiKeyPlacement::Query,
            ..
        }
        | ResolvedAuth::None => {}
        ResolvedAuth::Unsupported {
            auth_type,
            source_file,
            line,
        } => {
            return Err(PlanError::PreFlightFailed(vec![Diagnostic::error(
                DiagnosticKind::UnsupportedAuth,
                source_file.as_deref().or(spec.source_path.as_deref()),
                *line,
                format!("unsupported auth type `{auth_type}`"),
            )]));
        }
    }

    // 4. Materialize request body and default `Content-Type` when omitted.
    let body = match &spec.body {
        RequestBody::None => Bytes::new(),
        RequestBody::Json(raw) => {
            let rendered = render_template(raw, vars)?;
            ensure_default_content_type(&mut headers, "application/json");
            Bytes::from(rendered)
        }
        RequestBody::Text(raw) => {
            let rendered = render_template(raw, vars)?;
            if !rendered.is_empty() {
                ensure_default_content_type(&mut headers, "text/plain; charset=utf-8");
            }
            Bytes::from(rendered)
        }
        RequestBody::Xml(raw) => {
            let rendered = render_template(raw, vars)?;
            ensure_default_content_type(&mut headers, "application/xml");
            Bytes::from(rendered)
        }
        RequestBody::Sparql(raw) => {
            let rendered = render_template(raw, vars)?;
            ensure_default_content_type(&mut headers, "application/sparql-query");
            Bytes::from(rendered)
        }
        RequestBody::FormUrlEncoded(fields) => {
            let mut serializer = url::form_urlencoded::Serializer::new(String::new());
            for field in fields.iter().filter(|f| !f.disabled) {
                let k = render_template(&field.name, vars)?;
                let v = render_template(&field.value, vars)?;
                serializer.append_pair(&k, &v);
            }
            ensure_default_content_type(&mut headers, "application/x-www-form-urlencoded");
            Bytes::from(serializer.finish())
        }
        RequestBody::MultipartForm(fields) => {
            let (payload, content_type) =
                build_multipart_body(fields, spec.source_path.as_deref(), vars)?;
            let hv =
                HeaderValue::from_str(&content_type).map_err(|err| PlanError::InvalidHeader {
                    name: "Content-Type".to_owned(),
                    message: err.to_string(),
                })?;
            headers.insert(header::CONTENT_TYPE, hv);
            Bytes::from(payload)
        }
        RequestBody::Unsupported { body_type, line } => {
            return Err(PlanError::PreFlightFailed(vec![Diagnostic::error(
                DiagnosticKind::UnsupportedBody,
                spec.source_path.as_deref(),
                *line,
                format!("unsupported request body type `{body_type}`"),
            )]));
        }
    };

    // 5. Construct `brunt_http::HttpRequest` including per-request overrides.
    let mut http_req = HttpRequest::new(method, url.as_str())?;
    http_req.headers = headers;
    http_req.body = body;
    http_req.timeout = spec
        .settings
        .timeout_ms
        .filter(|&ms| ms > 0)
        .map(Duration::from_millis);
    http_req.max_redirects = match spec.settings.follow_redirects {
        Some(false) => Some(0),
        _ => spec.settings.max_redirects,
    };

    Ok(http_req)
}

fn ensure_default_content_type(headers: &mut HeaderMap, value: &'static str) {
    if !headers.contains_key(header::CONTENT_TYPE) {
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(value));
    }
}

fn validate_http_url(url: &str) -> Result<(), String> {
    let parsed = Url::parse(url).map_err(|err| err.to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!("unsupported URL scheme {:?}", parsed.scheme()));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(
            "credentials in the URL are not supported; use auth headers instead".to_owned(),
        );
    }
    Ok(())
}

/// Replaces `:param` segments in the path portion of `url` without touching
/// scheme, host, port, query, or fragment.
fn apply_path_params(url: &str, spec: &RequestSpec, vars: &VarStore) -> Result<String, PlanError> {
    let path_params: Vec<_> = spec
        .params
        .iter()
        .filter(|p| !p.disabled && p.kind == ParamKind::Path)
        .collect();
    if path_params.is_empty() {
        return Ok(url.to_owned());
    }

    let encode = spec.settings.encode_url.unwrap_or(true);
    let authority_start = url.find("://").map(|i| i + 3).unwrap_or(0);
    let path_start = url[authority_start..]
        .find('/')
        .map(|i| authority_start + i)
        .unwrap_or(url.len());
    let path_end = url[path_start..]
        .find(['?', '#'])
        .map(|i| path_start + i)
        .unwrap_or(url.len());

    let prefix = &url[..path_start];
    let mut path_part = url[path_start..path_end].to_owned();
    let suffix = &url[path_end..];

    for param in path_params {
        let name = render_template(&param.name, vars)?;
        if name.is_empty() {
            continue;
        }
        let value = render_template(&param.value, vars)?;
        let encoded = if encode {
            percent_encode_path_segment(&value)
        } else {
            value
        };
        let needle = format!(":{name}");
        path_part = replace_path_token(&path_part, &needle, &encoded);
    }

    Ok(format!("{prefix}{path_part}{suffix}"))
}

fn replace_path_token(path: &str, needle: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut rest = path;
    while let Some(idx) = rest.find(needle) {
        let after = idx + needle.len();
        let bounded = rest[after..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_');
        if bounded {
            out.push_str(&rest[..idx]);
            out.push_str(replacement);
            rest = &rest[after..];
        } else {
            out.push_str(&rest[..after]);
            rest = &rest[after..];
        }
    }
    out.push_str(rest);
    out
}

fn percent_encode_path_segment(input: &str) -> String {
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

fn resolve_multipart_path(raw: &str, request_file: Option<&Path>) -> PathBuf {
    let path = PathBuf::from(raw);
    if path.is_absolute() || path.is_file() {
        return path;
    }
    if let Some(parent) = request_file.and_then(Path::parent) {
        let joined = parent.join(&path);
        if joined.is_file() {
            return joined;
        }
    }
    path
}

fn build_multipart_body(
    fields: &[brunt_collection::MultipartField],
    request_file: Option<&Path>,
    vars: &VarStore,
) -> Result<(Vec<u8>, String), PlanError> {
    enum ResolvedPart {
        Text {
            name: String,
            value: String,
        },
        File {
            name: String,
            file_name: String,
            bytes: Vec<u8>,
        },
    }

    let mut parts = Vec::new();
    for field in fields.iter().filter(|f| !f.disabled) {
        let name = escape_multipart_quoted(&render_template(&field.name, vars)?);
        match &field.value {
            MultipartValue::Text(raw) => {
                parts.push(ResolvedPart::Text {
                    name,
                    value: render_template(raw, vars)?,
                });
            }
            MultipartValue::Files(paths) => {
                for raw_path in paths {
                    let rendered_path = render_template(raw_path, vars)?;
                    let resolved = resolve_multipart_path(&rendered_path, request_file);
                    let bytes =
                        fs::read(&resolved).map_err(|source| PlanError::MultipartFileIo {
                            path: resolved.clone(),
                            source,
                        })?;
                    let file_name = resolved
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("upload.bin");
                    parts.push(ResolvedPart::File {
                        name: name.clone(),
                        file_name: escape_multipart_quoted(file_name),
                        bytes,
                    });
                }
            }
        }
    }

    let mut boundary = "----bruntFormBoundary7MA4YWxkTrZu0gW".to_owned();
    while parts.iter().any(|p| match p {
        ResolvedPart::Text { value, .. } => value.contains(&boundary),
        ResolvedPart::File { bytes, .. } => bytes
            .windows(boundary.len())
            .any(|w| w == boundary.as_bytes()),
    }) {
        boundary.push('X');
    }

    let mut body = Vec::new();
    for part in parts {
        match part {
            ResolvedPart::Text { name, value } => {
                body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
                body.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
                );
                body.extend_from_slice(value.as_bytes());
                body.extend_from_slice(b"\r\n");
            }
            ResolvedPart::File {
                name,
                file_name,
                bytes,
            } => {
                body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
                body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{name}\"; filename=\"{file_name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
                    )
                    .as_bytes(),
                );
                body.extend_from_slice(&bytes);
                body.extend_from_slice(b"\r\n");
            }
        }
    }

    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Ok((body, format!("multipart/form-data; boundary={boundary}")))
}

fn escape_multipart_quoted(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace(['\r', '\n'], " ")
}

/// Standard RFC 4648 base64 encoder (used for HTTP Basic auth headers).
fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_rfc4648_base64_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foob"), "Zm9vYg==");
        assert_eq!(encode_base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(encode_base64(b"alice:s3cr3t"), "YWxpY2U6czNjcjN0");
    }
}
