use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use saphyr_parser::Parser;
use serde::de::{self, DeserializeOwned, IgnoredAny, MapAccess, Visitor};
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

/// Deserializes an OpenCollection variable value, accepting either a YAML scalar
/// (`str`, `int`, `float`, `bool`, `null`) or a typed mapping (`{ type: number, data: "2" }`).
pub(crate) fn deserialize_opt_variable_value<'de, D>(
    deserializer: D,
) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    struct TypedDataScalar(Option<String>);

    impl<'de> Deserialize<'de> for TypedDataScalar {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct DataVisitor;

            impl<'de> Visitor<'de> for DataVisitor {
                type Value = Option<String>;

                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("a scalar value, null, sequence, or mapping")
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
                    deserializer.deserialize_any(DataVisitor)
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

                fn visit_seq<A: de::SeqAccess<'de>>(
                    self,
                    mut seq: A,
                ) -> Result<Self::Value, A::Error> {
                    while seq.next_element::<IgnoredAny>()?.is_some() {}
                    Ok(None)
                }

                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                    while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                    Ok(None)
                }
            }

            deserializer.deserialize_any(DataVisitor).map(Self)
        }
    }

    struct VariableValueVisitor;

    impl<'de> Visitor<'de> for VariableValueVisitor {
        type Value = Option<String>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a scalar string/number/bool, null, or typed `{ type, data }` mapping")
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
            deserializer.deserialize_any(VariableValueVisitor)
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

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut data: Option<String> = None;
            while let Some(key) = map.next_key::<String>()? {
                if key == "data" {
                    let parsed: TypedDataScalar = map.next_value()?;
                    data = parsed.0;
                } else {
                    let _: IgnoredAny = map.next_value()?;
                }
            }
            Ok(data)
        }
    }

    deserializer.deserialize_option(VariableValueVisitor)
}

/// Deserializes an optional YAML boolean loosely (accepting booleans, `"true"`/`"false"`,
/// or `null`, and ignoring unexpected types as `None`).
pub(crate) fn deserialize_opt_bool_loose<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    struct LooseBoolVisitor;

    impl<'de> Visitor<'de> for LooseBoolVisitor {
        type Value = Option<bool>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an optional boolean or null")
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
            deserializer.deserialize_any(LooseBoolVisitor)
        }

        fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
            Ok(Some(value))
        }

        fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
            match value.trim().to_ascii_lowercase().as_str() {
                "true" => Ok(Some(true)),
                "false" => Ok(Some(false)),
                _ => Ok(None),
            }
        }

        fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(None)
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(None)
        }
    }

    deserializer.deserialize_option(LooseBoolVisitor)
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
