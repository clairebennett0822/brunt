use std::collections::{BTreeMap, HashSet};
use std::env;
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use serde::de::{self, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};

use crate::brunt_config::load_brunt_config;
use crate::model::merge_header_scope;
use crate::serde_util::{
    collect_unknown_fields, deserialize_null_default, deserialize_opt_bool_loose,
    deserialize_opt_scalar_string, deserialize_opt_variable_value, deserialize_scalar_string,
    parse_yaml_with_lines,
};
use crate::yaml_lines::YamlLineIndex;
use crate::{
    ActionPhase, ActionSelector, ActionVariable, ApiKeyPlacement, Assertion, AuthConfig,
    BruntConfig, BundledManifest, Collection, CollectionError, CollectionItem, Environment, Folder,
    HttpMethod, InvalidFile, KeyValue, LoadedRequest, MultipartField, MultipartValue, Param,
    ParamKind, ParseWarning, RequestBody, RequestSettings, RequestSpec, ResolvedAuth,
    RuntimeAction, RuntimeSpec, Script, ScriptPhase, UnsupportedRequest, Variable,
};

const ROOT_FILENAMES: [&str; 2] = ["opencollection.yml", "opencollection.yaml"];
const FOLDER_FILENAMES: [&str; 2] = ["folder.yml", "folder.yaml"];
const BRUNT_CONFIG_FILENAMES: [&str; 2] = ["brunt.yml", "brunt.yaml"];

// ---------------------------------------------------------------------------
// Raw YAML deserialization types (written from public OpenCollection docs)
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct RawOpenCollection {
    #[serde(
        default,
        alias = "openCollection",
        deserialize_with = "deserialize_opt_scalar_string"
    )]
    opencollection: Option<String>,
    #[serde(default)]
    info: Option<RawCollectionInfo>,
    #[serde(default)]
    config: Option<RawCollectionConfig>,
    #[serde(default)]
    request: Option<RawScopeRequest>,
    #[serde(default)]
    runtime: Option<RawScopeRuntime>,
    #[serde(default)]
    auth: Option<RawAuth>,
    #[serde(default, deserialize_with = "deserialize_opt_bool_loose")]
    bundled: Option<bool>,
    #[serde(default)]
    items: Option<RawBundledItems>,
    #[serde(default)]
    extensions: Option<RawExtensions>,
    #[serde(default, rename = "docs")]
    _docs: Option<IgnoredAny>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

/// Tracks whether an `opencollection.yml` manifest contains inline `items`
/// (as used by single-file bundled OpenCollection exports).
#[derive(Debug, Default)]
struct RawBundledItems {
    has_entries: bool,
}

impl<'de> Deserialize<'de> for RawBundledItems {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BundledItemsVisitor;

        impl<'de> Visitor<'de> for BundledItemsVisitor {
            type Value = RawBundledItems;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a sequence, mapping, or null for OpenCollection `items`")
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(RawBundledItems { has_entries: false })
            }

            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(RawBundledItems { has_entries: false })
            }

            fn visit_some<D: Deserializer<'de>>(
                self,
                deserializer: D,
            ) -> Result<Self::Value, D::Error> {
                deserializer.deserialize_any(BundledItemsVisitor)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut count = 0usize;
                while seq.next_element::<IgnoredAny>()?.is_some() {
                    count += 1;
                }
                Ok(RawBundledItems {
                    has_entries: count > 0,
                })
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut count = 0usize;
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {
                    count += 1;
                }
                Ok(RawBundledItems {
                    has_entries: count > 0,
                })
            }

            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(RawBundledItems { has_entries: false })
            }

            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(RawBundledItems { has_entries: false })
            }

            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(RawBundledItems { has_entries: false })
            }

            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(RawBundledItems { has_entries: false })
            }

            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(RawBundledItems { has_entries: false })
            }
        }

        deserializer.deserialize_any(BundledItemsVisitor)
    }
}

#[derive(Debug, Default, Deserialize)]
struct RawCollectionInfo {
    #[serde(default, deserialize_with = "deserialize_opt_scalar_string")]
    name: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_scalar_string")]
    version: Option<String>,
    #[serde(default, rename = "summary")]
    _summary: Option<IgnoredAny>,
    #[serde(default, rename = "description")]
    _description: Option<IgnoredAny>,
    #[serde(default, rename = "type")]
    _kind: Option<IgnoredAny>,
    #[serde(default, rename = "authors")]
    _authors: Option<IgnoredAny>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawCollectionConfig {
    #[serde(default, rename = "proxy")]
    _proxy: Option<IgnoredAny>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawExtensions {
    #[serde(default)]
    bruno: Option<RawBrunoExtension>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    ignore: Vec<String>,
    #[serde(default, rename = "presets")]
    _presets: Option<IgnoredAny>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawBrunoExtension {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    ignore: Vec<String>,
    #[serde(default, rename = "presets")]
    _presets: Option<IgnoredAny>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawFolder {
    #[serde(default)]
    info: Option<RawFolderInfo>,
    #[serde(default)]
    request: Option<RawScopeRequest>,
    #[serde(default)]
    runtime: Option<RawScopeRuntime>,
    #[serde(default)]
    auth: Option<RawAuth>,
    #[serde(default, rename = "docs")]
    _docs: Option<IgnoredAny>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawFolderInfo {
    #[serde(default, deserialize_with = "deserialize_opt_scalar_string")]
    name: Option<String>,
    #[serde(default, rename = "type")]
    _kind: Option<IgnoredAny>,
    #[serde(default)]
    seq: Option<u64>,
    #[serde(default, rename = "tags")]
    _tags: Option<IgnoredAny>,
    #[serde(default, rename = "description")]
    _description: Option<IgnoredAny>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawScopeRequest {
    #[serde(default)]
    auth: Option<RawAuth>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    headers: Vec<RawKeyValue>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    variables: Vec<RawVariable>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    scripts: Vec<RawScript>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    actions: Vec<RawAction>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawScopeRuntime {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    variables: Vec<RawVariable>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    scripts: Vec<RawScript>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    actions: Vec<RawAction>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

/// Lightweight probe deserialized before `RawRequestFile` so non-HTTP request
/// types (`websocket`, `graphql`, `grpc`) skip HTTP-only schema validation and
/// stray OpenAPI/Swagger/AsyncAPI documents are detected cleanly.
#[derive(Debug, Default, Deserialize)]
struct RawFileProbe {
    #[serde(
        default,
        alias = "openCollection",
        deserialize_with = "deserialize_opt_scalar_string"
    )]
    opencollection: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_bool_loose")]
    bundled: Option<bool>,
    #[serde(default)]
    items: Option<RawBundledItems>,
    #[serde(default)]
    info: Option<RawProbeInfo>,
    #[serde(default)]
    http: Option<IgnoredAny>,
    #[serde(default)]
    openapi: Option<IgnoredAny>,
    #[serde(default)]
    swagger: Option<IgnoredAny>,
    #[serde(default)]
    asyncapi: Option<IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawProbeInfo {
    #[serde(default, deserialize_with = "deserialize_opt_scalar_string")]
    name: Option<String>,
    #[serde(
        default,
        rename = "type",
        deserialize_with = "deserialize_opt_scalar_string"
    )]
    kind: Option<String>,
    #[serde(default)]
    seq: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
struct RawRequestFile {
    #[serde(default)]
    info: Option<RawRequestInfo>,
    #[serde(default)]
    http: Option<RawHttpBlock>,
    #[serde(default)]
    auth: Option<RawAuth>,
    #[serde(default)]
    runtime: Option<RawRuntime>,
    #[serde(default)]
    settings: Option<RawSettings>,
    #[serde(default, rename = "docs")]
    _docs: Option<IgnoredAny>,
    #[serde(default, rename = "examples")]
    _examples: Option<IgnoredAny>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawRequestInfo {
    #[serde(default, deserialize_with = "deserialize_opt_scalar_string")]
    name: Option<String>,
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    seq: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    tags: Vec<String>,
    #[serde(default, rename = "description")]
    _description: Option<IgnoredAny>,
    #[serde(default, rename = "summary")]
    _summary: Option<IgnoredAny>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawHttpBlock {
    #[serde(default, deserialize_with = "deserialize_opt_scalar_string")]
    method: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_scalar_string")]
    url: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    headers: Vec<RawKeyValue>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    params: Vec<RawParam>,
    #[serde(default)]
    auth: Option<RawAuth>,
    #[serde(default)]
    body: Option<RawBody>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawKeyValue {
    #[serde(default, deserialize_with = "deserialize_scalar_string")]
    name: String,
    #[serde(default, deserialize_with = "deserialize_scalar_string")]
    value: String,
    #[serde(default)]
    disabled: bool,
    #[serde(default, rename = "description")]
    _description: Option<IgnoredAny>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawParam {
    #[serde(default, deserialize_with = "deserialize_scalar_string")]
    name: String,
    #[serde(default, deserialize_with = "deserialize_scalar_string")]
    value: String,
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    disabled: bool,
    #[serde(default, rename = "description")]
    _description: Option<IgnoredAny>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawVariable {
    #[serde(default, deserialize_with = "deserialize_scalar_string")]
    name: String,
    #[serde(default, deserialize_with = "deserialize_opt_variable_value")]
    value: Option<String>,
    #[serde(default)]
    secret: bool,
    #[serde(default)]
    disabled: bool,
    #[serde(default, rename = "description")]
    _description: Option<IgnoredAny>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawEnvironment {
    #[serde(default, deserialize_with = "deserialize_opt_scalar_string")]
    name: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    variables: Vec<RawVariable>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawRuntime {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    variables: Vec<RawVariable>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    actions: Vec<RawAction>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    assertions: Vec<RawAssertion>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    scripts: Vec<RawScript>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawAction {
    #[serde(
        default,
        rename = "type",
        deserialize_with = "deserialize_scalar_string"
    )]
    action_type: String,
    #[serde(default, deserialize_with = "deserialize_opt_scalar_string")]
    phase: Option<String>,
    #[serde(default)]
    selector: Option<RawActionSelector>,
    #[serde(default)]
    variable: Option<RawActionVariable>,
    #[serde(default, deserialize_with = "deserialize_opt_scalar_string")]
    value: Option<String>,
    #[serde(default)]
    disabled: bool,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawActionSelector {
    #[serde(default, deserialize_with = "deserialize_scalar_string")]
    expression: String,
    #[serde(
        default,
        alias = "type",
        deserialize_with = "deserialize_opt_scalar_string"
    )]
    method: Option<String>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug)]
struct RawActionVariable {
    name: String,
    scope: Option<String>,
    extra: BTreeMap<String, IgnoredAny>,
}

impl<'de> Deserialize<'de> for RawActionVariable {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ActionVarVisitor;

        impl<'de> Visitor<'de> for ActionVarVisitor {
            type Value = RawActionVariable;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a variable name string or { name, scope } mapping")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(RawActionVariable {
                    name: value.to_owned(),
                    scope: None,
                    extra: BTreeMap::new(),
                })
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut name = String::new();
                let mut scope = None;
                let mut extra = BTreeMap::new();
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "name" => {
                            let val: ScalarString = map.next_value()?;
                            name = val.0;
                        }
                        "scope" => {
                            let val: OptScalarString = map.next_value()?;
                            scope = val.0;
                        }
                        _ => {
                            let ignored: IgnoredAny = map.next_value()?;
                            extra.insert(key, ignored);
                        }
                    }
                }
                Ok(RawActionVariable { name, scope, extra })
            }
        }

        deserializer.deserialize_any(ActionVarVisitor)
    }
}

#[derive(Debug, Default, Deserialize)]
struct RawAssertion {
    #[serde(default, deserialize_with = "deserialize_scalar_string")]
    expression: String,
    #[serde(default, deserialize_with = "deserialize_scalar_string")]
    operator: String,
    #[serde(default, deserialize_with = "deserialize_scalar_string")]
    value: String,
    #[serde(default)]
    disabled: bool,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawScript {
    #[serde(
        default,
        rename = "type",
        deserialize_with = "deserialize_scalar_string"
    )]
    phase: String,
    #[serde(default, deserialize_with = "deserialize_scalar_string")]
    code: String,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawSettings {
    #[serde(default, rename = "encodeUrl")]
    encode_url: Option<bool>,
    #[serde(default)]
    timeout: Option<u64>,
    #[serde(default, rename = "followRedirects")]
    follow_redirects: Option<bool>,
    #[serde(default, rename = "maxRedirects")]
    max_redirects: Option<usize>,
    #[serde(default, rename = "forwardAuthorizationHeader")]
    forward_authorization_header: Option<bool>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawBody {
    #[serde(
        default,
        rename = "type",
        deserialize_with = "deserialize_opt_scalar_string"
    )]
    body_type: Option<String>,
    #[serde(default)]
    data: Option<RawBodyData>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug)]
enum RawBodyData {
    Empty,
    Scalar(String),
    Entries(Vec<RawBodyEntry>),
    Other,
}

#[derive(Debug, Default, Deserialize)]
struct RawBodyEntry {
    #[serde(default, deserialize_with = "deserialize_scalar_string")]
    name: String,
    #[serde(
        default,
        rename = "type",
        deserialize_with = "deserialize_opt_scalar_string"
    )]
    field_type: Option<String>,
    #[serde(default)]
    value: Option<RawStringOrVec>,
    #[serde(default)]
    disabled: bool,
    #[serde(default, rename = "description")]
    _description: Option<IgnoredAny>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug)]
enum RawStringOrVec {
    Single(String),
    List(Vec<String>),
}

impl<'de> Deserialize<'de> for RawStringOrVec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StringOrVecVisitor;

        impl<'de> Visitor<'de> for StringOrVecVisitor {
            type Value = RawStringOrVec;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a scalar string or list of strings")
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(RawStringOrVec::Single(String::new()))
            }

            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(RawStringOrVec::Single(String::new()))
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(RawStringOrVec::Single(v.to_owned()))
            }

            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(RawStringOrVec::Single(v))
            }

            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(RawStringOrVec::Single(v.to_string()))
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(RawStringOrVec::Single(v.to_string()))
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(RawStringOrVec::Single(v.to_string()))
            }

            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(RawStringOrVec::Single(v.to_string()))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some(item) = seq.next_element::<ScalarString>()? {
                    out.push(item.0);
                }
                Ok(RawStringOrVec::List(out))
            }
        }

        deserializer.deserialize_any(StringOrVecVisitor)
    }
}

impl<'de> Deserialize<'de> for RawBodyData {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BodyDataVisitor;

        impl<'de> Visitor<'de> for BodyDataVisitor {
            type Value = RawBodyData;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a string, sequence of form entries, mapping, or null")
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(RawBodyData::Empty)
            }

            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(RawBodyData::Empty)
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(RawBodyData::Scalar(v.to_owned()))
            }

            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(RawBodyData::Scalar(v))
            }

            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(RawBodyData::Scalar(v.to_string()))
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(RawBodyData::Scalar(v.to_string()))
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(RawBodyData::Scalar(v.to_string()))
            }

            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(RawBodyData::Scalar(v.to_string()))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = seq.next_element::<RawBodyEntry>()? {
                    entries.push(entry);
                }
                Ok(RawBodyData::Entries(entries))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(RawBodyData::Other)
            }
        }

        deserializer.deserialize_any(BodyDataVisitor)
    }
}

#[derive(Debug)]
struct ScalarString(String);

impl<'de> Deserialize<'de> for ScalarString {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_scalar_string(deserializer).map(Self)
    }
}

#[derive(Debug)]
struct OptScalarString(Option<String>);

impl<'de> Deserialize<'de> for OptScalarString {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_opt_scalar_string(deserializer).map(Self)
    }
}

/// Raw auth node supporting both scalar shorthands (`auth: inherit`, `auth: none`),
/// flat Bruno 4.x maps (`type: bearer`, `token: ...`), and nested OpenCollection
/// maps (`type: bearer`, `bearer: { token: ... }`).
#[derive(Debug)]
struct RawAuth {
    kind: RawAuthKind,
    extra_keys: Vec<String>,
}

#[derive(Debug)]
enum RawAuthKind {
    Inherit,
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
        placement: String,
    },
    Unsupported(String),
}

#[derive(Debug, Default, Deserialize)]
struct NestedBearer {
    #[serde(default, deserialize_with = "deserialize_scalar_string")]
    token: String,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct NestedBasic {
    #[serde(default, deserialize_with = "deserialize_scalar_string")]
    username: String,
    #[serde(default, deserialize_with = "deserialize_scalar_string")]
    password: String,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct NestedApiKey {
    #[serde(
        default,
        alias = "name",
        deserialize_with = "deserialize_scalar_string"
    )]
    key: String,
    #[serde(default, deserialize_with = "deserialize_scalar_string")]
    value: String,
    #[serde(
        default,
        alias = "in",
        deserialize_with = "deserialize_opt_scalar_string"
    )]
    placement: Option<String>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

impl<'de> Deserialize<'de> for RawAuth {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct AuthVisitor;

        impl<'de> Visitor<'de> for AuthVisitor {
            type Value = RawAuth;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an auth shorthand (`inherit` / `none`) or auth configuration map")
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(RawAuth {
                    kind: RawAuthKind::None,
                    extra_keys: Vec::new(),
                })
            }

            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(RawAuth {
                    kind: RawAuthKind::None,
                    extra_keys: Vec::new(),
                })
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                let kind = match value.trim().to_ascii_lowercase().as_str() {
                    "inherit" => RawAuthKind::Inherit,
                    "none" | "" => RawAuthKind::None,
                    other => RawAuthKind::Unsupported(other.to_owned()),
                };
                Ok(RawAuth {
                    kind,
                    extra_keys: Vec::new(),
                })
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut auth_type: Option<String> = None;
                let mut token: Option<String> = None;
                let mut username: Option<String> = None;
                let mut password: Option<String> = None;
                let mut key_name: Option<String> = None;
                let mut key_value: Option<String> = None;
                let mut placement: Option<String> = None;
                let mut extra_keys: Vec<String> = Vec::new();

                while let Some(k) = map.next_key::<String>()? {
                    match k.as_str() {
                        "type" => {
                            let val: ScalarString = map.next_value()?;
                            auth_type = Some(val.0);
                        }
                        "token" => {
                            let val: ScalarString = map.next_value()?;
                            token = Some(val.0);
                        }
                        "username" => {
                            let val: ScalarString = map.next_value()?;
                            username = Some(val.0);
                        }
                        "password" => {
                            let val: ScalarString = map.next_value()?;
                            password = Some(val.0);
                        }
                        "key" | "name" => {
                            let val: ScalarString = map.next_value()?;
                            key_name = Some(val.0);
                        }
                        "value" => {
                            let val: ScalarString = map.next_value()?;
                            key_value = Some(val.0);
                        }
                        "placement" | "in" => {
                            let val: ScalarString = map.next_value()?;
                            placement = Some(val.0);
                        }
                        "bearer" => {
                            let nested: NestedBearer = map.next_value()?;
                            token = Some(nested.token);
                            for ek in nested.extra.keys() {
                                extra_keys.push(format!("bearer.{ek}"));
                            }
                        }
                        "basic" => {
                            let nested: NestedBasic = map.next_value()?;
                            username = Some(nested.username);
                            password = Some(nested.password);
                            for ek in nested.extra.keys() {
                                extra_keys.push(format!("basic.{ek}"));
                            }
                        }
                        "apikey" | "apiKey" => {
                            let nested: NestedApiKey = map.next_value()?;
                            key_name = Some(nested.key);
                            key_value = Some(nested.value);
                            if nested.placement.is_some() {
                                placement = nested.placement;
                            }
                            for ek in nested.extra.keys() {
                                extra_keys.push(format!("{k}.{ek}"));
                            }
                        }
                        other => {
                            let _: IgnoredAny = map.next_value()?;
                            extra_keys.push(other.to_owned());
                        }
                    }
                }

                let normalized = auth_type
                    .as_deref()
                    .unwrap_or("none")
                    .trim()
                    .to_ascii_lowercase();
                let (kind, report_extra) = match normalized.as_str() {
                    "inherit" => (RawAuthKind::Inherit, true),
                    "none" | "" => (RawAuthKind::None, true),
                    "bearer" => (
                        RawAuthKind::Bearer {
                            token: token.unwrap_or_default(),
                        },
                        true,
                    ),
                    "basic" => (
                        RawAuthKind::Basic {
                            username: username.unwrap_or_default(),
                            password: password.unwrap_or_default(),
                        },
                        true,
                    ),
                    "apikey" => (
                        RawAuthKind::ApiKey {
                            key: key_name.unwrap_or_default(),
                            value: key_value.unwrap_or_default(),
                            placement: placement.unwrap_or_else(|| "header".to_owned()),
                        },
                        true,
                    ),
                    other => (RawAuthKind::Unsupported(other.to_owned()), false),
                };

                Ok(RawAuth {
                    kind,
                    extra_keys: if report_extra { extra_keys } else { Vec::new() },
                })
            }
        }

        deserializer.deserialize_any(AuthVisitor)
    }
}

// ---------------------------------------------------------------------------
// Inheritance scope
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
struct ScopeLayer {
    source_file: Option<PathBuf>,
    auth: AuthConfig,
    headers: Vec<KeyValue>,
    variables: Vec<Variable>,
    scripts: Vec<Script>,
    actions: Vec<RuntimeAction>,
}

fn resolve_auth(
    request_auth: &AuthConfig,
    request_file: Option<&Path>,
    ancestors: &[ScopeLayer],
) -> ResolvedAuth {
    if let Some(resolved) = auth_to_resolved(request_auth, request_file) {
        return resolved;
    }
    for layer in ancestors.iter().rev() {
        if let Some(resolved) = auth_to_resolved(&layer.auth, layer.source_file.as_deref()) {
            return resolved;
        }
    }
    ResolvedAuth::None
}

fn auth_to_resolved(auth: &AuthConfig, source_file: Option<&Path>) -> Option<ResolvedAuth> {
    match auth {
        AuthConfig::Inherit => None,
        AuthConfig::None => Some(ResolvedAuth::None),
        AuthConfig::Bearer { token } => Some(ResolvedAuth::Bearer {
            token: token.clone(),
        }),
        AuthConfig::Basic { username, password } => Some(ResolvedAuth::Basic {
            username: username.clone(),
            password: password.clone(),
        }),
        AuthConfig::ApiKey {
            key,
            value,
            placement,
        } => Some(ResolvedAuth::ApiKey {
            key: key.clone(),
            value: value.clone(),
            placement: *placement,
        }),
        AuthConfig::Unsupported { auth_type, line } => Some(ResolvedAuth::Unsupported {
            auth_type: auth_type.clone(),
            source_file: source_file.map(Path::to_path_buf),
            line: *line,
        }),
    }
}

// ---------------------------------------------------------------------------
// Public loading APIs
// ---------------------------------------------------------------------------

/// Loads an entire OpenCollection directory rooted at `root`.
///
/// Expects `opencollection.yml` (or `opencollection.yaml`) in `root`, loads
/// `environments/*.yml`, optional `brunt.yml`, and recursively walks folders
/// and request files while resolving auth, header, variable, and script
/// inheritance.
pub fn load_collection(root: impl AsRef<Path>) -> Result<Collection, CollectionError> {
    let root = root.as_ref();
    let Some(root_file) = find_first_existing(root, &ROOT_FILENAMES) else {
        return Err(CollectionError::MissingRoot {
            path: root.join(ROOT_FILENAMES[0]),
        });
    };

    let mut warnings = Vec::new();
    let mut invalid_files = Vec::new();
    let parsed_root = load_root_manifest(&root_file, &mut warnings)?;

    let mut ignore_names: HashSet<String> = HashSet::from([
        ".git".to_owned(),
        "node_modules".to_owned(),
        "environments".to_owned(),
    ]);
    for entry in parsed_root.ignore {
        ignore_names.insert(entry);
    }

    let environments = load_environments(root, &mut warnings, Some(&mut invalid_files))?;
    let brunt_config = load_optional_brunt_config(root, &mut warnings)?;

    let root_layer = ScopeLayer {
        source_file: Some(root_file),
        auth: parsed_root.auth.clone(),
        headers: parsed_root.headers.clone(),
        variables: parsed_root.variables.clone(),
        scripts: parsed_root.scripts.clone(),
        actions: parsed_root.actions.clone(),
    };
    let ancestors = vec![root_layer];

    let items = load_directory_items(
        root,
        &ignore_names,
        &ancestors,
        &mut warnings,
        &mut invalid_files,
    )?;

    let resolved_root = absolutize_and_normalize(root);
    let default_name = resolved_root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("collection")
        .to_owned();

    Ok(Collection {
        name: parsed_root.name.unwrap_or(default_name),
        version: parsed_root.version,
        spec_version: parsed_root.spec_version,
        root: root.to_path_buf(),
        auth: parsed_root.auth,
        headers: parsed_root.headers,
        variables: parsed_root.variables,
        scripts: parsed_root.scripts,
        actions: parsed_root.actions,
        environments,
        items,
        brunt_config,
        warnings,
        invalid_files,
        bundled_manifest: parsed_root.bundled_manifest,
    })
}

/// Loads a single OpenCollection request YAML file and resolves inheritance
/// from any enclosing `folder.yml` files and `opencollection.yml` root.
pub fn load_request_file(path: impl AsRef<Path>) -> Result<LoadedRequest, CollectionError> {
    let path = path.as_ref();
    let content = fs::read_to_string(path).map_err(|source| CollectionError::Io {
        path: path.to_path_buf(),
        source,
    })?;

    let mut warnings = Vec::new();
    let mut ancestors = Vec::new();
    let mut collection_root = None;
    let mut environments = BTreeMap::new();
    let mut brunt_config = None;

    let resolved_path = absolutize_and_normalize(path);
    if let Some(parent) = resolved_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        if let Some((root_dir, root_file, folder_dirs)) = find_enclosing_collection(parent) {
            let parsed_root = load_root_manifest(&root_file, &mut warnings)?;
            ancestors.push(ScopeLayer {
                source_file: Some(root_file),
                auth: parsed_root.auth,
                headers: parsed_root.headers,
                variables: parsed_root.variables,
                scripts: parsed_root.scripts,
                actions: parsed_root.actions,
            });
            for dir in folder_dirs {
                if let Some(folder_file) = find_first_existing(&dir, &FOLDER_FILENAMES) {
                    let parsed_folder = load_folder_manifest(&folder_file, &mut warnings)?;
                    ancestors.push(ScopeLayer {
                        source_file: Some(folder_file),
                        auth: parsed_folder.auth,
                        headers: parsed_folder.headers,
                        variables: parsed_folder.variables,
                        scripts: parsed_folder.scripts,
                        actions: parsed_folder.actions,
                    });
                }
            }
            environments = load_environments(&root_dir, &mut warnings, None)?;
            brunt_config = load_optional_brunt_config(&root_dir, &mut warnings)?;
            collection_root = Some(root_dir);
        } else if let Some(folder_file) = find_first_existing(parent, &FOLDER_FILENAMES) {
            let parsed_folder = load_folder_manifest(&folder_file, &mut warnings)?;
            ancestors.push(ScopeLayer {
                source_file: Some(folder_file),
                auth: parsed_folder.auth,
                headers: parsed_folder.headers,
                variables: parsed_folder.variables,
                scripts: parsed_folder.scripts,
                actions: parsed_folder.actions,
            });
        }
    }

    let parsed = parse_request_file_yaml(&content, Some(path), &ancestors, &mut warnings)?;
    let request = match parsed {
        ParsedRequestFile::Http(req) => *req,
        ParsedRequestFile::Unsupported(unsup) => {
            return Err(CollectionError::InvalidRequest {
                path: path.to_path_buf(),
                message: format!(
                    "unsupported request type `{}` (only `http` is supported in v0.1)",
                    unsup.request_type
                ),
            });
        }
        ParsedRequestFile::NonCollection { kind, .. } => {
            return Err(CollectionError::InvalidRequest {
                path: path.to_path_buf(),
                message: format!("file is a `{kind}` specification, not an OpenCollection request"),
            });
        }
    };

    Ok(LoadedRequest {
        request,
        collection_root,
        environments,
        brunt_config,
        warnings,
    })
}

/// Parses a standalone OpenCollection HTTP request YAML string without ancestor inheritance.
pub fn parse_request_yaml(
    yaml: &str,
    source_path: Option<&Path>,
) -> Result<(RequestSpec, Vec<ParseWarning>), CollectionError> {
    let mut warnings = Vec::new();
    match parse_request_file_yaml(yaml, source_path, &[], &mut warnings)? {
        ParsedRequestFile::Http(req) => Ok((*req, warnings)),
        ParsedRequestFile::Unsupported(unsup) => Err(CollectionError::InvalidRequest {
            path: source_path
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("<inline>")),
            message: format!(
                "unsupported request type `{}` (only `http` is supported in v0.1)",
                unsup.request_type
            ),
        }),
        ParsedRequestFile::NonCollection { kind, .. } => Err(CollectionError::InvalidRequest {
            path: source_path
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("<inline>")),
            message: format!("file is a `{kind}` specification, not an OpenCollection request"),
        }),
    }
}

/// Parses an OpenCollection environment YAML string.
pub fn parse_environment_yaml(
    yaml: &str,
    source_path: Option<&Path>,
) -> Result<(Environment, Vec<ParseWarning>), CollectionError> {
    let mut warnings = Vec::new();
    let default_name = source_path
        .and_then(|p| p.file_stem())
        .and_then(|s| s.to_str())
        .unwrap_or("default")
        .to_owned();

    if yaml.trim().is_empty() {
        return Ok((
            Environment {
                name: default_name,
                path: source_path.map(Path::to_path_buf),
                variables: Vec::new(),
            },
            warnings,
        ));
    }

    let (raw, lines): (RawEnvironment, _) = parse_yaml_with_lines(yaml, source_path)?;
    collect_unknown_fields(&raw.extra, "", source_path, &lines, &mut warnings);

    let variables = convert_variables(
        raw.variables,
        "variables",
        source_path,
        &lines,
        &mut warnings,
    );

    Ok((
        Environment {
            name: raw.name.unwrap_or(default_name),
            path: source_path.map(Path::to_path_buf),
            variables,
        },
        warnings,
    ))
}

// ---------------------------------------------------------------------------
// Internal loaders & converters
// ---------------------------------------------------------------------------

struct ParsedRoot {
    name: Option<String>,
    version: Option<String>,
    spec_version: Option<String>,
    auth: AuthConfig,
    headers: Vec<KeyValue>,
    variables: Vec<Variable>,
    scripts: Vec<Script>,
    actions: Vec<RuntimeAction>,
    ignore: Vec<String>,
    bundled_manifest: Option<BundledManifest>,
}

struct ParsedFolder {
    name: Option<String>,
    seq: Option<u64>,
    auth: AuthConfig,
    headers: Vec<KeyValue>,
    variables: Vec<Variable>,
    scripts: Vec<Script>,
    actions: Vec<RuntimeAction>,
}

enum ParsedRequestFile {
    Http(Box<RequestSpec>),
    Unsupported(UnsupportedRequest),
    NonCollection {
        kind: &'static str,
        line: Option<usize>,
    },
}

fn load_root_manifest(
    path: &Path,
    warnings: &mut Vec<ParseWarning>,
) -> Result<ParsedRoot, CollectionError> {
    let content = fs::read_to_string(path).map_err(|source| CollectionError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if content.trim().is_empty() {
        return Ok(ParsedRoot {
            name: None,
            version: None,
            spec_version: None,
            auth: AuthConfig::None,
            headers: Vec::new(),
            variables: Vec::new(),
            scripts: Vec::new(),
            actions: Vec::new(),
            ignore: Vec::new(),
            bundled_manifest: None,
        });
    }

    let (raw, lines): (RawOpenCollection, _) = parse_yaml_with_lines(&content, Some(path))?;
    collect_unknown_fields(&raw.extra, "", Some(path), &lines, warnings);

    let has_inline_items = raw.items.as_ref().is_some_and(|items| items.has_entries);
    let bundled_manifest = if raw.bundled == Some(true) || has_inline_items {
        let line = if has_inline_items {
            lines.line_of("items").or_else(|| lines.line_of("bundled"))
        } else {
            lines.line_of("bundled").or_else(|| lines.line_of("items"))
        };
        Some(BundledManifest {
            path: path.to_path_buf(),
            line,
        })
    } else {
        None
    };

    let (name, version) = match raw.info {
        Some(info) => {
            collect_unknown_fields(&info.extra, "info", Some(path), &lines, warnings);
            (info.name, info.version)
        }
        None => (None, None),
    };

    if let Some(config) = raw.config {
        collect_unknown_fields(&config.extra, "config", Some(path), &lines, warnings);
    }

    let mut ignore = Vec::new();
    if let Some(extensions) = raw.extensions {
        collect_unknown_fields(
            &extensions.extra,
            "extensions",
            Some(path),
            &lines,
            warnings,
        );
        ignore.extend(extensions.ignore);
        if let Some(bruno) = extensions.bruno {
            collect_unknown_fields(
                &bruno.extra,
                "extensions.bruno",
                Some(path),
                &lines,
                warnings,
            );
            ignore.extend(bruno.ignore);
        }
    }

    let (auth, headers, mut variables, mut scripts, mut actions) =
        extract_scope_request(raw.request, raw.auth, Some(path), &lines, warnings);

    if let Some(runtime) = raw.runtime {
        collect_unknown_fields(&runtime.extra, "runtime", Some(path), &lines, warnings);
        variables.extend(convert_variables(
            runtime.variables,
            "runtime.variables",
            Some(path),
            &lines,
            warnings,
        ));
        scripts.extend(convert_scripts(
            runtime.scripts,
            "runtime.scripts",
            Some(path),
            &lines,
            warnings,
        ));
        actions.extend(convert_actions(
            runtime.actions,
            "runtime.actions",
            Some(path),
            &lines,
            warnings,
        ));
    }

    Ok(ParsedRoot {
        name,
        version,
        spec_version: raw.opencollection,
        auth,
        headers,
        variables,
        scripts,
        actions,
        ignore,
        bundled_manifest,
    })
}

fn load_folder_manifest(
    path: &Path,
    warnings: &mut Vec<ParseWarning>,
) -> Result<ParsedFolder, CollectionError> {
    let content = fs::read_to_string(path).map_err(|source| CollectionError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if content.trim().is_empty() {
        return Ok(ParsedFolder {
            name: None,
            seq: None,
            auth: AuthConfig::Inherit,
            headers: Vec::new(),
            variables: Vec::new(),
            scripts: Vec::new(),
            actions: Vec::new(),
        });
    }

    let (raw, lines): (RawFolder, _) = parse_yaml_with_lines(&content, Some(path))?;
    collect_unknown_fields(&raw.extra, "", Some(path), &lines, warnings);

    let (name, seq) = match raw.info {
        Some(info) => {
            collect_unknown_fields(&info.extra, "info", Some(path), &lines, warnings);
            (info.name, info.seq)
        }
        None => (None, None),
    };

    let has_explicit_auth =
        raw.request.as_ref().is_some_and(|r| r.auth.is_some()) || raw.auth.is_some();

    let (mut auth, headers, mut variables, mut scripts, mut actions) =
        extract_scope_request(raw.request, raw.auth, Some(path), &lines, warnings);

    // Folders that omit `auth` pass through their parent's auth rather than clearing it.
    if !has_explicit_auth {
        auth = AuthConfig::Inherit;
    }

    if let Some(runtime) = raw.runtime {
        collect_unknown_fields(&runtime.extra, "runtime", Some(path), &lines, warnings);
        variables.extend(convert_variables(
            runtime.variables,
            "runtime.variables",
            Some(path),
            &lines,
            warnings,
        ));
        scripts.extend(convert_scripts(
            runtime.scripts,
            "runtime.scripts",
            Some(path),
            &lines,
            warnings,
        ));
        actions.extend(convert_actions(
            runtime.actions,
            "runtime.actions",
            Some(path),
            &lines,
            warnings,
        ));
    }

    Ok(ParsedFolder {
        name,
        seq,
        auth,
        headers,
        variables,
        scripts,
        actions,
    })
}

#[allow(clippy::type_complexity)]
fn extract_scope_request(
    request: Option<RawScopeRequest>,
    top_auth: Option<RawAuth>,
    file: Option<&Path>,
    lines: &YamlLineIndex,
    warnings: &mut Vec<ParseWarning>,
) -> (
    AuthConfig,
    Vec<KeyValue>,
    Vec<Variable>,
    Vec<Script>,
    Vec<RuntimeAction>,
) {
    let mut auth = AuthConfig::None;
    let mut headers = Vec::new();
    let mut variables = Vec::new();
    let mut scripts = Vec::new();
    let mut actions = Vec::new();

    if let Some(req) = request {
        collect_unknown_fields(&req.extra, "request", file, lines, warnings);
        if let Some(raw_auth) = req.auth {
            auth = convert_auth(raw_auth, "request.auth", file, lines, warnings);
        } else if let Some(raw_auth) = top_auth {
            auth = convert_auth(raw_auth, "auth", file, lines, warnings);
        }
        headers = convert_key_values(req.headers, "request.headers", file, lines, warnings);
        variables = convert_variables(req.variables, "request.variables", file, lines, warnings);
        scripts = convert_scripts(req.scripts, "request.scripts", file, lines, warnings);
        actions = convert_actions(req.actions, "request.actions", file, lines, warnings);
    } else if let Some(raw_auth) = top_auth {
        auth = convert_auth(raw_auth, "auth", file, lines, warnings);
    }

    (auth, headers, variables, scripts, actions)
}

fn load_environments(
    root: &Path,
    warnings: &mut Vec<ParseWarning>,
    mut invalid_files: Option<&mut Vec<InvalidFile>>,
) -> Result<BTreeMap<String, Environment>, CollectionError> {
    let env_dir = root.join("environments");
    if !env_dir.is_dir() {
        return Ok(BTreeMap::new());
    }

    let mut files = Vec::new();
    let read_dir = fs::read_dir(&env_dir).map_err(|source| CollectionError::Io {
        path: env_dir.clone(),
        source,
    })?;
    for entry in read_dir {
        let entry = entry.map_err(|source| CollectionError::Io {
            path: env_dir.clone(),
            source,
        })?;
        let path = entry.path();
        if path.is_file() && is_yaml_file(&path) {
            files.push(path);
        }
    }
    files.sort();

    let mut environments = BTreeMap::new();
    for path in files {
        let content = fs::read_to_string(&path).map_err(|source| CollectionError::Io {
            path: path.clone(),
            source,
        })?;
        match parse_environment_yaml(&content, Some(&path)) {
            Ok((env, env_warnings)) => {
                warnings.extend(env_warnings);
                environments.insert(env.name.clone(), env);
            }
            Err(err) => {
                if let Some(ref mut out) = invalid_files {
                    out.push(error_to_invalid_file(err, &path));
                } else {
                    return Err(err);
                }
            }
        }
    }

    Ok(environments)
}

fn load_optional_brunt_config(
    root: &Path,
    warnings: &mut Vec<ParseWarning>,
) -> Result<Option<BruntConfig>, CollectionError> {
    let Some(path) = find_first_existing(root, &BRUNT_CONFIG_FILENAMES) else {
        return Ok(None);
    };
    let (config, cfg_warnings) = load_brunt_config(&path)?;
    warnings.extend(cfg_warnings);
    Ok(Some(config))
}

fn load_directory_items(
    dir: &Path,
    ignore_names: &HashSet<String>,
    ancestors: &[ScopeLayer],
    warnings: &mut Vec<ParseWarning>,
    invalid_files: &mut Vec<InvalidFile>,
) -> Result<Vec<CollectionItem>, CollectionError> {
    let mut entries = Vec::new();
    let read_dir = fs::read_dir(dir).map_err(|source| CollectionError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in read_dir {
        let entry = entry.map_err(|source| CollectionError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        entries.push(entry.path());
    }
    entries.sort();

    let mut items = Vec::new();
    for path in entries {
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if should_ignore_entry(file_name, ignore_names) {
            continue;
        }

        if path.is_dir() {
            let folder = load_folder_dir(&path, ignore_names, ancestors, warnings, invalid_files)?;
            // Skip completely empty non-collection directories that contain neither folder.yml nor items.
            if !folder.items.is_empty() || find_first_existing(&path, &FOLDER_FILENAMES).is_some() {
                items.push(CollectionItem::Folder(folder));
            }
        } else if path.is_file() && is_yaml_file(&path) {
            if is_special_yaml(file_name) {
                continue;
            }
            let content = fs::read_to_string(&path).map_err(|source| CollectionError::Io {
                path: path.clone(),
                source,
            })?;
            match parse_request_file_yaml(&content, Some(&path), ancestors, warnings) {
                Ok(ParsedRequestFile::Http(req)) => items.push(CollectionItem::Request(req)),
                Ok(ParsedRequestFile::Unsupported(unsup)) => {
                    items.push(CollectionItem::UnsupportedRequest(unsup));
                }
                Ok(ParsedRequestFile::NonCollection { kind, line }) => {
                    warnings.push(ParseWarning::general(
                        Some(path),
                        line,
                        format!(
                            "skipping non-OpenCollection YAML file (detected top-level `{kind}:` specification)"
                        ),
                    ));
                }
                Err(err) => {
                    invalid_files.push(error_to_invalid_file(err, &path));
                }
            }
        }
    }

    items.sort_by_key(|item| {
        let (seq, name, path_str) = match item {
            CollectionItem::Request(req) => (
                req.seq.unwrap_or(u64::MAX),
                req.name.to_ascii_lowercase(),
                req.source_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            ),
            CollectionItem::UnsupportedRequest(req) => (
                req.seq.unwrap_or(u64::MAX),
                req.name.to_ascii_lowercase(),
                req.source_path.to_string_lossy().into_owned(),
            ),
            CollectionItem::Folder(folder) => (
                folder.seq.unwrap_or(u64::MAX),
                folder.name.to_ascii_lowercase(),
                folder.path.to_string_lossy().into_owned(),
            ),
        };
        (seq, name, path_str)
    });

    Ok(items)
}

fn load_folder_dir(
    dir: &Path,
    ignore_names: &HashSet<String>,
    ancestors: &[ScopeLayer],
    warnings: &mut Vec<ParseWarning>,
    invalid_files: &mut Vec<InvalidFile>,
) -> Result<Folder, CollectionError> {
    let default_name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("folder")
        .to_owned();

    let empty_folder = || ParsedFolder {
        name: None,
        seq: None,
        auth: AuthConfig::Inherit,
        headers: Vec::new(),
        variables: Vec::new(),
        scripts: Vec::new(),
        actions: Vec::new(),
    };

    let (parsed, folder_file) = match find_first_existing(dir, &FOLDER_FILENAMES) {
        Some(file) => match load_folder_manifest(&file, warnings) {
            Ok(parsed) => (parsed, Some(file)),
            Err(err) => {
                invalid_files.push(error_to_invalid_file(err, &file));
                (empty_folder(), Some(file))
            }
        },
        None => (empty_folder(), None),
    };

    let mut next_ancestors = ancestors.to_vec();
    next_ancestors.push(ScopeLayer {
        source_file: folder_file,
        auth: parsed.auth.clone(),
        headers: parsed.headers.clone(),
        variables: parsed.variables.clone(),
        scripts: parsed.scripts.clone(),
        actions: parsed.actions.clone(),
    });

    let items = load_directory_items(dir, ignore_names, &next_ancestors, warnings, invalid_files)?;

    Ok(Folder {
        name: parsed.name.unwrap_or(default_name),
        path: dir.to_path_buf(),
        seq: parsed.seq,
        auth: parsed.auth,
        headers: parsed.headers,
        variables: parsed.variables,
        scripts: parsed.scripts,
        actions: parsed.actions,
        items,
    })
}

fn error_to_invalid_file(err: CollectionError, fallback_path: &Path) -> InvalidFile {
    match err {
        CollectionError::Yaml {
            path,
            line,
            message,
        } => InvalidFile {
            path,
            line,
            message,
        },
        CollectionError::InvalidRequest { path, message } => InvalidFile {
            path,
            line: None,
            message,
        },
        other => InvalidFile {
            path: fallback_path.to_path_buf(),
            line: None,
            message: other.to_string(),
        },
    }
}

fn parse_request_file_yaml(
    yaml: &str,
    source_path: Option<&Path>,
    ancestors: &[ScopeLayer],
    warnings: &mut Vec<ParseWarning>,
) -> Result<ParsedRequestFile, CollectionError> {
    let default_name = source_path
        .and_then(|p| p.file_stem())
        .and_then(|s| s.to_str())
        .unwrap_or("request")
        .to_owned();

    // Probe top-level metadata first so bundled manifests, non-HTTP request types
    // (`websocket`, `graphql`, `grpc`), and stray OpenAPI/Swagger/AsyncAPI specs are
    // handled cleanly before HTTP-only deserialization.
    let (probe, probe_lines): (RawFileProbe, _) = parse_yaml_with_lines(yaml, source_path)?;
    if probe.http.is_none() {
        let has_inline_items = probe.items.as_ref().is_some_and(|items| items.has_entries);
        if probe.bundled == Some(true) || (probe.opencollection.is_some() && has_inline_items) {
            return Err(CollectionError::InvalidRequest {
                path: source_path
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| PathBuf::from("<inline>")),
                message: "bundled OpenCollection format (`bundled: true` / inline `items:`) is not supported; export or open the collection as a directory of individual request YAML files".to_owned(),
            });
        }
        if probe.opencollection.is_some() {
            return Err(CollectionError::InvalidRequest {
                path: source_path
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| PathBuf::from("<inline>")),
                message: "file is an OpenCollection root manifest (`opencollection.yml`), not a single request file; pass its directory instead".to_owned(),
            });
        }
    }
    if let Some(info) = &probe.info {
        if let Some(kind_str) = info.kind.as_deref() {
            if !kind_str.eq_ignore_ascii_case("http") {
                return Ok(ParsedRequestFile::Unsupported(UnsupportedRequest {
                    name: info.name.clone().unwrap_or(default_name),
                    request_type: kind_str.to_owned(),
                    seq: info.seq,
                    source_path: source_path
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| PathBuf::from("<inline>")),
                    line: probe_lines.line_of("info.type"),
                }));
            }
        }
    }
    if probe.http.is_none() {
        let non_collection = if probe.openapi.is_some() {
            Some(("openapi", probe_lines.line_of("openapi")))
        } else if probe.swagger.is_some() {
            Some(("swagger", probe_lines.line_of("swagger")))
        } else if probe.asyncapi.is_some() {
            Some(("asyncapi", probe_lines.line_of("asyncapi")))
        } else {
            None
        };
        if let Some((kind, line)) = non_collection {
            return Ok(ParsedRequestFile::NonCollection { kind, line });
        }
    }

    let (raw, lines): (RawRequestFile, _) = parse_yaml_with_lines(yaml, source_path)?;

    let (name, kind, seq, tags) = match raw.info {
        Some(info) => {
            collect_unknown_fields(&info.extra, "info", source_path, &lines, warnings);
            (
                info.name.unwrap_or(default_name),
                info.kind,
                info.seq,
                info.tags,
            )
        }
        None => (default_name, None, None, Vec::new()),
    };

    if let Some(kind_str) = kind.as_deref() {
        if !kind_str.eq_ignore_ascii_case("http") {
            return Ok(ParsedRequestFile::Unsupported(UnsupportedRequest {
                name,
                request_type: kind_str.to_owned(),
                seq,
                source_path: source_path
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| PathBuf::from("<inline>")),
                line: lines.line_of("info.type"),
            }));
        }
    }

    collect_unknown_fields(&raw.extra, "", source_path, &lines, warnings);

    let Some(http) = raw.http else {
        return Err(CollectionError::InvalidRequest {
            path: source_path
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("<inline>")),
            message: "missing required `http` section".to_owned(),
        });
    };
    collect_unknown_fields(&http.extra, "http", source_path, &lines, warnings);

    let method_str = http.method.ok_or_else(|| CollectionError::InvalidRequest {
        path: source_path
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("<inline>")),
        message: "missing required `http.method` field".to_owned(),
    })?;
    let method =
        HttpMethod::from_str(&method_str).map_err(|message| CollectionError::InvalidRequest {
            path: source_path
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("<inline>")),
            message,
        })?;

    let url = http.url.ok_or_else(|| CollectionError::InvalidRequest {
        path: source_path
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("<inline>")),
        message: "missing required `http.url` field".to_owned(),
    })?;

    let headers = convert_key_values(http.headers, "http.headers", source_path, &lines, warnings);
    let params = convert_params(http.params, "http.params", source_path, &lines, warnings);

    let auth = if let Some(raw_auth) = http.auth {
        convert_auth(raw_auth, "http.auth", source_path, &lines, warnings)
    } else if let Some(raw_auth) = raw.auth {
        convert_auth(raw_auth, "auth", source_path, &lines, warnings)
    } else {
        AuthConfig::None
    };

    let effective_auth = resolve_auth(&auth, source_path, ancestors);

    let body = match http.body {
        Some(raw_body) => convert_body(raw_body, source_path, &lines, warnings),
        None => RequestBody::None,
    };

    let runtime = match raw.runtime {
        Some(raw_rt) => {
            collect_unknown_fields(&raw_rt.extra, "runtime", source_path, &lines, warnings);
            RuntimeSpec {
                variables: convert_variables(
                    raw_rt.variables,
                    "runtime.variables",
                    source_path,
                    &lines,
                    warnings,
                ),
                actions: convert_actions(
                    raw_rt.actions,
                    "runtime.actions",
                    source_path,
                    &lines,
                    warnings,
                ),
                assertions: convert_assertions(
                    raw_rt.assertions,
                    "runtime.assertions",
                    source_path,
                    &lines,
                    warnings,
                ),
                scripts: convert_scripts(
                    raw_rt.scripts,
                    "runtime.scripts",
                    source_path,
                    &lines,
                    warnings,
                ),
            }
        }
        None => RuntimeSpec::default(),
    };

    let settings = match raw.settings {
        Some(raw_settings) => {
            collect_unknown_fields(
                &raw_settings.extra,
                "settings",
                source_path,
                &lines,
                warnings,
            );
            RequestSettings {
                encode_url: raw_settings.encode_url,
                // Bruno writes `timeout: 0` when no per-request timeout override is configured.
                timeout_ms: raw_settings.timeout.filter(|&ms| ms > 0),
                follow_redirects: raw_settings.follow_redirects,
                max_redirects: raw_settings.max_redirects,
                forward_authorization_header: raw_settings.forward_authorization_header,
            }
        }
        None => RequestSettings::default(),
    };

    let mut inherited_headers = Vec::new();
    let mut inherited_variables = Vec::new();
    let mut inherited_scripts = Vec::new();
    let mut inherited_actions = Vec::new();
    for layer in ancestors {
        merge_header_scope(&mut inherited_headers, &layer.headers);
        inherited_variables.extend(layer.variables.iter().cloned());
        inherited_scripts.extend(layer.scripts.iter().cloned());
        inherited_actions.extend(layer.actions.iter().cloned());
    }

    Ok(ParsedRequestFile::Http(Box::new(RequestSpec {
        name,
        method,
        url,
        headers,
        params,
        auth,
        effective_auth,
        body,
        runtime,
        settings,
        tags,
        seq,
        source_path: source_path.map(Path::to_path_buf),
        inherited_headers,
        inherited_variables,
        inherited_scripts,
        inherited_actions,
    })))
}

fn convert_auth(
    raw: RawAuth,
    prefix: &str,
    file: Option<&Path>,
    lines: &YamlLineIndex,
    warnings: &mut Vec<ParseWarning>,
) -> AuthConfig {
    for key in raw.extra_keys {
        let field = format!("{prefix}.{key}");
        let line = lines.line_of(&field);
        warnings.push(ParseWarning::unknown_field(
            file.map(Path::to_path_buf),
            line,
            field,
        ));
    }

    match raw.kind {
        RawAuthKind::Inherit => AuthConfig::Inherit,
        RawAuthKind::None => AuthConfig::None,
        RawAuthKind::Bearer { token } => AuthConfig::Bearer { token },
        RawAuthKind::Basic { username, password } => AuthConfig::Basic { username, password },
        RawAuthKind::ApiKey {
            key,
            value,
            placement,
        } => {
            let placement = match placement.trim().to_ascii_lowercase().as_str() {
                "header" | "" => ApiKeyPlacement::Header,
                "query" => ApiKeyPlacement::Query,
                other => {
                    warnings.push(ParseWarning::general(
                        file.map(Path::to_path_buf),
                        lines
                            .line_of(&format!("{prefix}.placement"))
                            .or_else(|| lines.line_of(&format!("{prefix}.in")))
                            .or_else(|| lines.line_of(prefix)),
                        format!("unknown apikey placement `{other}` (defaulting to `header`)"),
                    ));
                    ApiKeyPlacement::Header
                }
            };
            AuthConfig::ApiKey {
                key,
                value,
                placement,
            }
        }
        RawAuthKind::Unsupported(auth_type) => AuthConfig::Unsupported {
            auth_type,
            line: lines
                .line_of(&format!("{prefix}.type"))
                .or_else(|| lines.line_of(prefix)),
        },
    }
}

fn convert_body(
    raw: RawBody,
    file: Option<&Path>,
    lines: &YamlLineIndex,
    warnings: &mut Vec<ParseWarning>,
) -> RequestBody {
    collect_unknown_fields(&raw.extra, "http.body", file, lines, warnings);
    let body_type = raw
        .body_type
        .as_deref()
        .unwrap_or("none")
        .trim()
        .to_ascii_lowercase();

    match body_type.as_str() {
        "none" | "" => RequestBody::None,
        "json" => RequestBody::Json(extract_scalar_body(raw.data)),
        "text" => RequestBody::Text(extract_scalar_body(raw.data)),
        "xml" => RequestBody::Xml(extract_scalar_body(raw.data)),
        "sparql" => RequestBody::Sparql(extract_scalar_body(raw.data)),
        "form-urlencoded" => {
            let entries = match raw.data {
                Some(RawBodyData::Entries(list)) => list
                    .into_iter()
                    .enumerate()
                    .map(|(idx, entry)| {
                        let prefix = format!("http.body.data[{idx}]");
                        collect_unknown_fields(&entry.extra, &prefix, file, lines, warnings);
                        let value = match entry.value {
                            Some(RawStringOrVec::Single(s)) => s,
                            Some(RawStringOrVec::List(v)) => v.join(","),
                            None => String::new(),
                        };
                        KeyValue {
                            name: entry.name,
                            value,
                            disabled: entry.disabled,
                        }
                    })
                    .collect(),
                _ => Vec::new(),
            };
            RequestBody::FormUrlEncoded(entries)
        }
        "multipart-form" => {
            let entries = match raw.data {
                Some(RawBodyData::Entries(list)) => list
                    .into_iter()
                    .enumerate()
                    .map(|(idx, entry)| {
                        let prefix = format!("http.body.data[{idx}]");
                        collect_unknown_fields(&entry.extra, &prefix, file, lines, warnings);
                        let is_file = entry
                            .field_type
                            .as_deref()
                            .is_some_and(|t| t.eq_ignore_ascii_case("file"));
                        let value = if is_file {
                            match entry.value {
                                Some(RawStringOrVec::List(files)) => MultipartValue::Files(files),
                                Some(RawStringOrVec::Single(path)) if !path.is_empty() => {
                                    MultipartValue::Files(vec![path])
                                }
                                _ => MultipartValue::Files(Vec::new()),
                            }
                        } else {
                            match entry.value {
                                Some(RawStringOrVec::Single(text)) => MultipartValue::Text(text),
                                Some(RawStringOrVec::List(items)) => {
                                    MultipartValue::Text(items.join(","))
                                }
                                None => MultipartValue::Text(String::new()),
                            }
                        };
                        MultipartField {
                            name: entry.name,
                            value,
                            disabled: entry.disabled,
                        }
                    })
                    .collect(),
                _ => Vec::new(),
            };
            RequestBody::MultipartForm(entries)
        }
        other => RequestBody::Unsupported {
            body_type: other.to_owned(),
            line: lines
                .line_of("http.body.type")
                .or_else(|| lines.line_of("http.body")),
        },
    }
}

fn extract_scalar_body(data: Option<RawBodyData>) -> String {
    match data {
        Some(RawBodyData::Scalar(s)) => s,
        _ => String::new(),
    }
}

fn convert_key_values(
    raw: Vec<RawKeyValue>,
    prefix: &str,
    file: Option<&Path>,
    lines: &YamlLineIndex,
    warnings: &mut Vec<ParseWarning>,
) -> Vec<KeyValue> {
    raw.into_iter()
        .enumerate()
        .map(|(idx, entry)| {
            let entry_prefix = format!("{prefix}[{idx}]");
            collect_unknown_fields(&entry.extra, &entry_prefix, file, lines, warnings);
            KeyValue {
                name: entry.name,
                value: entry.value,
                disabled: entry.disabled,
            }
        })
        .collect()
}

fn convert_params(
    raw: Vec<RawParam>,
    prefix: &str,
    file: Option<&Path>,
    lines: &YamlLineIndex,
    warnings: &mut Vec<ParseWarning>,
) -> Vec<Param> {
    raw.into_iter()
        .enumerate()
        .map(|(idx, entry)| {
            let entry_prefix = format!("{prefix}[{idx}]");
            collect_unknown_fields(&entry.extra, &entry_prefix, file, lines, warnings);
            let kind = match entry
                .kind
                .as_deref()
                .unwrap_or("query")
                .trim()
                .to_ascii_lowercase()
                .as_str()
            {
                "query" | "" => ParamKind::Query,
                "path" => ParamKind::Path,
                other => {
                    warnings.push(ParseWarning::general(
                        file.map(Path::to_path_buf),
                        lines
                            .line_of(&format!("{entry_prefix}.type"))
                            .or_else(|| lines.line_of(&entry_prefix)),
                        format!("unknown param type `{other}` (defaulting to `query`)"),
                    ));
                    ParamKind::Query
                }
            };
            Param {
                name: entry.name,
                value: entry.value,
                kind,
                disabled: entry.disabled,
            }
        })
        .collect()
}

fn convert_variables(
    raw: Vec<RawVariable>,
    prefix: &str,
    file: Option<&Path>,
    lines: &YamlLineIndex,
    warnings: &mut Vec<ParseWarning>,
) -> Vec<Variable> {
    raw.into_iter()
        .enumerate()
        .map(|(idx, entry)| {
            let entry_prefix = format!("{prefix}[{idx}]");
            collect_unknown_fields(&entry.extra, &entry_prefix, file, lines, warnings);
            Variable {
                name: entry.name,
                value: entry.value,
                secret: entry.secret,
                disabled: entry.disabled,
            }
        })
        .collect()
}

fn convert_actions(
    raw: Vec<RawAction>,
    prefix: &str,
    file: Option<&Path>,
    lines: &YamlLineIndex,
    warnings: &mut Vec<ParseWarning>,
) -> Vec<RuntimeAction> {
    raw.into_iter()
        .enumerate()
        .map(|(idx, entry)| {
            let entry_prefix = format!("{prefix}[{idx}]");
            collect_unknown_fields(&entry.extra, &entry_prefix, file, lines, warnings);
            let phase = match entry
                .phase
                .as_deref()
                .unwrap_or("after-response")
                .trim()
                .to_ascii_lowercase()
                .as_str()
            {
                "before-request" | "prerequest" => ActionPhase::BeforeRequest,
                "after-response" => ActionPhase::AfterResponse,
                other => ActionPhase::Other(other.to_owned()),
            };
            let selector = entry.selector.map(|sel| {
                let sel_prefix = format!("{entry_prefix}.selector");
                collect_unknown_fields(&sel.extra, &sel_prefix, file, lines, warnings);
                ActionSelector {
                    expression: sel.expression,
                    method: sel.method.unwrap_or_else(|| "jsonq".to_owned()),
                }
            });
            let variable = entry.variable.map(|var| {
                let var_prefix = format!("{entry_prefix}.variable");
                collect_unknown_fields(&var.extra, &var_prefix, file, lines, warnings);
                ActionVariable {
                    name: var.name,
                    scope: var.scope,
                }
            });
            RuntimeAction {
                action_type: entry.action_type,
                phase,
                selector,
                variable,
                value: entry.value,
                disabled: entry.disabled,
                source_file: file.map(Path::to_path_buf),
                line: lines.line_of(&entry_prefix),
            }
        })
        .collect()
}

fn convert_assertions(
    raw: Vec<RawAssertion>,
    prefix: &str,
    file: Option<&Path>,
    lines: &YamlLineIndex,
    warnings: &mut Vec<ParseWarning>,
) -> Vec<Assertion> {
    raw.into_iter()
        .enumerate()
        .map(|(idx, entry)| {
            let entry_prefix = format!("{prefix}[{idx}]");
            collect_unknown_fields(&entry.extra, &entry_prefix, file, lines, warnings);
            Assertion {
                expression: entry.expression,
                operator: entry.operator,
                value: entry.value,
                disabled: entry.disabled,
                line: lines.line_of(&entry_prefix),
            }
        })
        .collect()
}

fn convert_scripts(
    raw: Vec<RawScript>,
    prefix: &str,
    file: Option<&Path>,
    lines: &YamlLineIndex,
    warnings: &mut Vec<ParseWarning>,
) -> Vec<Script> {
    raw.into_iter()
        .enumerate()
        .map(|(idx, entry)| {
            let entry_prefix = format!("{prefix}[{idx}]");
            collect_unknown_fields(&entry.extra, &entry_prefix, file, lines, warnings);
            let phase = match entry.phase.trim().to_ascii_lowercase().as_str() {
                "before-request" | "prerequest" => ScriptPhase::BeforeRequest,
                "after-response" => ScriptPhase::AfterResponse,
                "tests" | "test" => ScriptPhase::Tests,
                other => ScriptPhase::Other(other.to_owned()),
            };
            Script {
                phase,
                code: entry.code,
                source_file: file.map(Path::to_path_buf),
                line: lines
                    .line_of(&format!("{entry_prefix}.code"))
                    .or_else(|| lines.line_of(&entry_prefix)),
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Filesystem helpers
// ---------------------------------------------------------------------------

fn absolutize_and_normalize(path: &Path) -> PathBuf {
    let combined = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };
    normalize_lexical(&combined)
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(component.as_os_str()),
            },
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                out.push(component.as_os_str());
            }
        }
    }
    out
}

fn find_first_existing(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    names
        .iter()
        .map(|name| dir.join(name))
        .find(|p| p.is_file())
}

fn find_enclosing_collection(start_dir: &Path) -> Option<(PathBuf, PathBuf, Vec<PathBuf>)> {
    let start_dir = absolutize_and_normalize(start_dir);
    let mut visited = Vec::new();
    let mut cursor = Some(start_dir.as_path());
    while let Some(dir) = cursor {
        if let Some(root_file) = find_first_existing(dir, &ROOT_FILENAMES) {
            visited.reverse();
            return Some((dir.to_path_buf(), root_file, visited));
        }
        visited.push(dir.to_path_buf());
        cursor = dir.parent().filter(|p| !p.as_os_str().is_empty());
    }
    None
}

fn is_yaml_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("yml") || ext.eq_ignore_ascii_case("yaml"))
}

fn is_special_yaml(file_name: &str) -> bool {
    ROOT_FILENAMES
        .iter()
        .chain(FOLDER_FILENAMES.iter())
        .chain(BRUNT_CONFIG_FILENAMES.iter())
        .any(|special| file_name.eq_ignore_ascii_case(special))
}

fn should_ignore_entry(file_name: &str, ignore_names: &HashSet<String>) -> bool {
    file_name.starts_with('.') || ignore_names.contains(file_name)
}
