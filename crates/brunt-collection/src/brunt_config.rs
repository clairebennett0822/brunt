use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde::de::IgnoredAny;

use crate::serde_util::{
    collect_unknown_fields, deserialize_null_default, deserialize_opt_scalar_string,
    parse_yaml_with_lines,
};
use crate::{BruntConfig, CollectionError, LoadProfile, ParseWarning, ScenarioConfig};

#[derive(Debug, Default, Deserialize)]
struct RawBruntConfig {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    allow_hosts: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    scenarios: BTreeMap<String, RawScenarioConfig>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawScenarioConfig {
    #[serde(default, deserialize_with = "deserialize_opt_scalar_string")]
    env: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    setup: Vec<PathBuf>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    steps: Vec<PathBuf>,
    #[serde(default)]
    load: Option<RawLoadProfile>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    fail_if: Vec<String>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
struct RawLoadProfile {
    #[serde(default)]
    vus: Option<usize>,
    #[serde(default)]
    rate: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_opt_scalar_string")]
    duration: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_scalar_string")]
    warmup: Option<String>,
    #[serde(flatten)]
    extra: BTreeMap<String, IgnoredAny>,
}

/// Loads and parses a `brunt.yml` file from disk.
pub fn load_brunt_config(
    path: impl AsRef<Path>,
) -> Result<(BruntConfig, Vec<ParseWarning>), CollectionError> {
    let path = path.as_ref();
    let content = fs::read_to_string(path).map_err(|source| CollectionError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    parse_brunt_config_yaml(&content, Some(path))
}

/// Parses a `brunt.yml` YAML string into [`BruntConfig`] plus any non-fatal warnings.
pub fn parse_brunt_config_yaml(
    yaml: &str,
    source_path: Option<&Path>,
) -> Result<(BruntConfig, Vec<ParseWarning>), CollectionError> {
    if yaml.trim().is_empty() {
        return Ok((BruntConfig::default(), Vec::new()));
    }

    let (raw, lines): (RawBruntConfig, _) = parse_yaml_with_lines(yaml, source_path)?;
    let mut warnings = Vec::new();
    collect_unknown_fields(&raw.extra, "", source_path, &lines, &mut warnings);

    let mut scenarios = BTreeMap::new();
    for (name, raw_scenario) in raw.scenarios {
        let prefix = format!("scenarios.{name}");
        collect_unknown_fields(
            &raw_scenario.extra,
            &prefix,
            source_path,
            &lines,
            &mut warnings,
        );

        let load = match raw_scenario.load {
            Some(raw_load) => {
                let load_prefix = format!("{prefix}.load");
                collect_unknown_fields(
                    &raw_load.extra,
                    &load_prefix,
                    source_path,
                    &lines,
                    &mut warnings,
                );
                let duration = raw_load
                    .duration
                    .as_deref()
                    .map(|raw_dur| {
                        parse_duration_field(
                            raw_dur,
                            &format!("{load_prefix}.duration"),
                            source_path,
                        )
                    })
                    .transpose()?;
                let warmup = raw_load
                    .warmup
                    .as_deref()
                    .map(|raw_dur| {
                        parse_duration_field(raw_dur, &format!("{load_prefix}.warmup"), source_path)
                    })
                    .transpose()?;
                LoadProfile {
                    vus: raw_load.vus,
                    rate: raw_load.rate,
                    duration,
                    warmup,
                }
            }
            None => LoadProfile::default(),
        };

        scenarios.insert(
            name,
            ScenarioConfig {
                env: raw_scenario.env,
                setup: raw_scenario.setup,
                steps: raw_scenario.steps,
                load,
                fail_if: raw_scenario.fail_if,
            },
        );
    }

    Ok((
        BruntConfig {
            allow_hosts: raw.allow_hosts,
            scenarios,
        },
        warnings,
    ))
}

fn parse_duration_field(
    input: &str,
    field: &str,
    source_path: Option<&Path>,
) -> Result<Duration, CollectionError> {
    parse_human_duration(input).map_err(|reason| CollectionError::InvalidConfig {
        path: source_path
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("brunt.yml")),
        message: format!("invalid duration for `{field}` ({input:?}): {reason}"),
    })
}

/// Parses human-friendly durations such as `500ms`, `5s`, `1m`, `1m30s`, or `2h`.
pub fn parse_human_duration(input: &str) -> Result<Duration, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("duration cannot be empty".to_owned());
    }

    let bytes = trimmed.as_bytes();
    let mut i = 0;
    let mut total = Duration::ZERO;
    let mut parsed_any = false;

    while i < bytes.len() {
        let num_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == num_start {
            return Err(format!("expected a number at `{}`", &trimmed[i..]));
        }
        let amount: u64 = trimmed[num_start..i]
            .parse()
            .map_err(|_| format!("duration value overflow in `{}`", &trimmed[num_start..i]))?;

        let unit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        let unit = &trimmed[unit_start..i];
        let part = match unit {
            "ms" => Duration::from_millis(amount),
            "s" => Duration::from_secs(amount),
            "m" => amount
                .checked_mul(60)
                .map(Duration::from_secs)
                .ok_or_else(|| "duration overflow".to_owned())?,
            "h" => amount
                .checked_mul(3600)
                .map(Duration::from_secs)
                .ok_or_else(|| "duration overflow".to_owned())?,
            "" => {
                return Err("missing unit suffix (expected `ms`, `s`, `m`, or `h`)".to_owned());
            }
            other => {
                return Err(format!(
                    "unsupported duration unit `{other}` (expected `ms`, `s`, `m`, or `h`)"
                ));
            }
        };
        total = total
            .checked_add(part)
            .ok_or_else(|| "duration overflow".to_owned())?;
        parsed_any = true;
    }

    if !parsed_any {
        return Err("duration cannot be empty".to_owned());
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_human_durations() {
        assert_eq!(
            parse_human_duration("500ms").unwrap(),
            Duration::from_millis(500)
        );
        assert_eq!(parse_human_duration("5s").unwrap(), Duration::from_secs(5));
        assert_eq!(parse_human_duration("1m").unwrap(), Duration::from_secs(60));
        assert_eq!(
            parse_human_duration("1m30s").unwrap(),
            Duration::from_secs(90)
        );
        assert_eq!(
            parse_human_duration("2h").unwrap(),
            Duration::from_secs(7200)
        );
        assert!(parse_human_duration("30").is_err());
        assert!(parse_human_duration("10d").is_err());
        assert!(parse_human_duration("").is_err());
    }

    #[test]
    fn parses_brunt_yml_and_warns_on_unknown_fields() {
        let yaml = r#"
allow_hosts: [staging.example.com]
unknown_root: true
scenarios:
  checkout:
    env: staging
    setup: [auth/login.yml]
    steps: [checkout/cart.yml, checkout/order.yml]
    load: { vus: 20, duration: 1m, warmup: 5s, ramp: linear }
    fail_if: ["p99 > 300ms", "error_rate > 1%"]
"#;
        let (config, warnings) =
            parse_brunt_config_yaml(yaml, Some(Path::new("brunt.yml"))).unwrap();
        assert_eq!(config.allow_hosts, vec!["staging.example.com"]);
        let checkout = &config.scenarios["checkout"];
        assert_eq!(checkout.env.as_deref(), Some("staging"));
        assert_eq!(checkout.setup, vec![PathBuf::from("auth/login.yml")]);
        assert_eq!(
            checkout.steps,
            vec![
                PathBuf::from("checkout/cart.yml"),
                PathBuf::from("checkout/order.yml")
            ]
        );
        assert_eq!(checkout.load.vus, Some(20));
        assert_eq!(checkout.load.duration, Some(Duration::from_secs(60)));
        assert_eq!(checkout.load.warmup, Some(Duration::from_secs(5)));
        assert_eq!(checkout.fail_if, vec!["p99 > 300ms", "error_rate > 1%"]);

        assert_eq!(warnings.len(), 2);
        assert_eq!(warnings[0].field.as_deref(), Some("unknown_root"));
        assert_eq!(warnings[0].line, Some(3));
        assert_eq!(
            warnings[1].field.as_deref(),
            Some("scenarios.checkout.load.ramp")
        );
    }
}
