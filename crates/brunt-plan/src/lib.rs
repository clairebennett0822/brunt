//! Execution plan compiler, template/variable resolver, declarative runtime
//! action & assertion evaluator, Tier-2 static `bru.setVar` translator, and
//! pre-flight compatibility checker (`brunt check`).
//!
//! # Examples
//!
//! ```no_run
//! use brunt_collection::load_collection;
//! use brunt_plan::{PlanOptions, check_collection, compile_scenario};
//!
//! # fn demo() -> Result<(), Box<dyn std::error::Error>> {
//! let collection = load_collection("./my-api")?;
//! let options = PlanOptions::default().with_env("staging");
//!
//! let report = check_collection(&collection, &options);
//! println!(
//!     "{} loadable, {} unsupported",
//!     report.loadable_count(),
//!     report.unsupported_count()
//! );
//!
//! let plan = compile_scenario(&collection, "checkout", &options)?;
//! let mut vu = plan.new_vu_state();
//! let (http_request, _) = plan.setup[0].prepare(&mut vu)?;
//! println!("{} {}", http_request.method, http_request.url());
//! # Ok(())
//! # }
//! ```

mod action;
mod assertion;
mod compiler;
mod dynamic;
mod error;
mod jsonq;
mod script;
mod template;
mod vars;

pub use action::{ActionOutcome, CompiledAction};
pub use assertion::{AssertionResult, CompiledAssertion};
pub use compiler::{
    CompiledStep, ExecutionPlan, PlanOptions, StepOutcome, check_collection, check_loaded_request,
    check_request, check_scenario, compile_collection, compile_loaded_request, compile_request,
    compile_scenario,
};
pub use dynamic::{is_dynamic_var, resolve_dynamic_var};
pub use error::{
    CheckReport, Diagnostic, DiagnosticKind, DiagnosticSeverity, PlanError, RequestCheck,
    RequestStatus,
};
pub use vars::VarStore;
