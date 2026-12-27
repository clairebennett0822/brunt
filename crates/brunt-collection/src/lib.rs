//! Canonical request and scenario models parsed from OpenCollection YAML,
//! `curl` commands, and `brunt.yml`.
//!
//! # Examples
//!
//! ```no_run
//! use brunt_collection::{load_collection, parse_curl};
//!
//! # fn demo() -> Result<(), brunt_collection::CollectionError> {
//! let collection = load_collection("./my-api")?;
//! println!("loaded {} requests", collection.requests().len());
//!
//! let parsed = parse_curl("curl -X POST https://api.example.com/ping -d '{\"ok\":true}'")?;
//! println!("{} {}", parsed.request.method, parsed.request.url);
//! # Ok(())
//! # }
//! ```

mod brunt_config;
mod curl;
mod error;
mod model;
mod opencollection;
mod serde_util;
mod yaml_lines;

pub use brunt_config::{load_brunt_config, parse_brunt_config_yaml, parse_human_duration};
pub use curl::parse_curl;
pub use error::{CollectionError, ParseWarning};
pub use model::{
    ActionPhase, ActionSelector, ActionVariable, ApiKeyPlacement, Assertion, AuthConfig,
    BruntConfig, BundledManifest, Collection, CollectionItem, Environment, Folder, HttpMethod,
    InvalidFile, KeyValue, LoadProfile, LoadedRequest, MultipartField, MultipartValue, Param,
    ParamKind, ParsedCurl, RequestBody, RequestSettings, RequestSpec, ResolvedAuth, RuntimeAction,
    RuntimeSpec, ScenarioConfig, Script, ScriptPhase, UnsupportedRequest, Variable,
};
pub use opencollection::{
    load_collection, load_request_file, parse_environment_yaml, parse_request_yaml,
};
