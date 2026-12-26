use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use saphyr_parser::Parser;
use serde::de::{self, DeserializeOwned, IgnoredAny, Visitor};
use serde::{Deserialize, Deserializer};

use crate::yaml_lines::YamlLineIndex;
use crate::{CollectionError, ParseWarning};

pub(crate) fn parse_yaml_with_lines<T: DeserializeOwned>(
    input: &str,
    path: Option<&Path>,
) -> Result<(T, YamlLineIndex), CollectionError> {
    let parsed = serde_saphyr::from_str::<T>(input).map_err(|err| {
        let line = err
            .location()
            .map(|loc| loc.line() as usize)
            .or_else(|| first_scan_error_line(input));
        CollectionError::Yaml {
            path: path
                .map(Path::to_path_buf)
                .unwrap_or_else(|| "<inline>".into()),
            line,
            message: err.to_string(),
        }
    })?;
    let lines = YamlLineIndex::build(input);
    Ok((parsed, lines))
}

fn first_scan_error_line(input: &str) -> Option<usize> {
    for item in Parser::new_from_str(input) {
        if let Err(err) = item {
            return Some(err.marker().line());
        }
    }
    None
}

pub(crate) fn collect_unknown_fields(
    extra: &BTreeMap<String, IgnoredAny>,
    prefix: &str,
    file: Option<&Path>,
    lines: &YamlLineIndex,
    warnings: &mut Vec<ParseWarning>,
) {
    for key in extra.keys() {
        let field = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        let line = lines.line_of(&field);
        warnings.push(ParseWarning::unknown_field(
            file.map(Path::to_path_buf),
            line,
            field,
        ));
    }
}

/// Deserializes any YAML scalar (`str`, `int`, `float`, `bool`, or `null`) into a `String`.
///
/// Real-world OpenCollection YAML files frequently leave numeric header values,
/// query params, or assertion expectations unquoted (e.g. `value: 200` or `value: true`).
pub(crate) fn deserialize_scalar_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(deserialize_opt_scalar_string(deserializer)?.unwrap_or_default())
}

/// Deserializes an optional YAML scalar into `Option<String>`.
pub(crate) fn deserialize_opt_scalar_string<'de, D>(
    deserializer: D,
) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    struct ScalarStringVisitor;

    impl<'de> Visitor<'de> for ScalarStringVisitor {
        type Value = Option<String>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a string, number, boolean, or null")
        }

        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D: Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> Result<Self::Value, D::Error> {
            deserializer.deserialize_any(ScalarStringVisitor)
        }

        fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
            Ok(Some(value.to_owned()))
        }

        fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
            Ok(Some(value))
        }

        fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
            Ok(Some(value.to_string()))
        }

        fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
            Ok(Some(value.to_string()))
        }

        fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
            Ok(Some(value.to_string()))
        }

        fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
            Ok(Some(value.to_string()))
        }
    }

    deserializer.deserialize_option(ScalarStringVisitor)
}

/// Deserializes a value using `T::default()` when YAML contains an explicit `null`
/// or empty value (e.g. `headers:` or `variables: null`).
pub(crate) fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}
