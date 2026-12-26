use std::collections::{BTreeMap, BTreeSet};
use std::env;

use brunt_collection::Variable;

/// Isolated per-virtual-user variable store supporting static collection,
/// environment, request, and CLI layers plus runtime `set-variable` mutations
/// and `{{process.env.<NAME>}}` lookups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarStore {
    values: BTreeMap<String, String>,
    /// Variables set via CLI `--var` or runtime `set-variable` actions (highest precedence).
    overrides: BTreeSet<String>,
    /// Names of variables declared with `secret: true` (whether populated or unset).
    secrets: BTreeSet<String>,
    /// Explicit overrides for `{{process.env.<NAME>}}` lookups.
    process_env: BTreeMap<String, String>,
    /// Whether `{{process.env.<NAME>}}` falls back to `std::env::var`.
    allow_os_env: bool,
}

impl Default for VarStore {
    fn default() -> Self {
        Self::new()
    }
}

impl VarStore {
    pub fn new() -> Self {
        Self {
            values: BTreeMap::new(),
            overrides: BTreeSet::new(),
            secrets: BTreeSet::new(),
            process_env: BTreeMap::new(),
            allow_os_env: true,
        }
    }

    pub fn with_process_env(
        mut self,
        overrides: BTreeMap<String, String>,
        allow_os_env: bool,
    ) -> Self {
        self.process_env = overrides;
        self.allow_os_env = allow_os_env;
        self
    }

    /// Applies a slice of OpenCollection [`Variable`] declarations in order.
    ///
    /// Disabled variables are ignored. Secret variables without a value are
    /// recorded in `secrets` without overwriting an existing populated value
    /// from an outer layer.
    pub fn apply_variables(&mut self, vars: &[Variable]) {
        for var in vars {
            if var.disabled || var.name.is_empty() {
                continue;
            }
            if var.secret {
                self.secrets.insert(var.name.clone());
            }
            if let Some(value) = &var.value {
                self.values.insert(var.name.clone(), value.clone());
            }
        }
    }

    /// Sets or overrides a variable value at runtime (or from CLI overrides).
    pub fn set(&mut self, name: impl Into<String>, value: impl Into<String>) {
        let name = name.into();
        self.overrides.insert(name.clone());
        self.values.insert(name, value.into());
    }

    /// Sets a default variable value only when not already populated.
    pub(crate) fn set_default(&mut self, name: impl Into<String>, value: impl Into<String>) {
        let name = name.into();
        self.values.entry(name).or_insert_with(|| value.into());
    }

    /// Applies a request-scope variable value unless overridden by CLI `--var` or runtime actions.
    pub(crate) fn set_request_var(&mut self, name: impl Into<String>, value: impl Into<String>) {
        let name = name.into();
        if !self.overrides.contains(&name) {
            self.values.insert(name, value.into());
        }
    }

    /// Marks `name` as a secret variable (preserving any existing value).
    pub(crate) fn mark_secret(&mut self, name: impl Into<String>) {
        self.secrets.insert(name.into());
    }

    /// Returns `true` if `name` was set via CLI override or a runtime action.
    pub(crate) fn has_override(&self, name: &str) -> bool {
        self.overrides.contains(name)
    }

    /// Looks up a variable value, supporting `process.env.<NAME>` references.
    pub fn get(&self, name: &str) -> Option<String> {
        if let Some(env_key) = name.strip_prefix("process.env.") {
            if let Some(val) = self.process_env.get(env_key) {
                return Some(val.clone());
            }
            if self.allow_os_env {
                return env::var(env_key).ok();
            }
            return None;
        }
        self.values.get(name).cloned()
    }

    /// Returns `true` if `name` currently resolves to a value.
    pub fn contains(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Returns `true` if `name` was declared as `secret: true` and has no value yet.
    pub fn is_unset_secret(&self, name: &str) -> bool {
        self.secrets.contains(name) && !self.values.contains_key(name)
    }

    /// Returns `true` if `name` was declared as a secret variable.
    pub fn is_secret(&self, name: &str) -> bool {
        self.secrets.contains(name)
    }

    /// Returns an iterator over all currently populated variable key/value pairs.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.values.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    /// Returns all currently populated secret values (useful for redacting output).
    pub fn secret_values(&self) -> Vec<&str> {
        self.secrets
            .iter()
            .filter_map(|name| self.values.get(name).map(String::as_str))
            .filter(|v| !v.is_empty())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_secrets_and_process_env_overrides() {
        let mut store = VarStore::new().with_process_env(
            BTreeMap::from([("API_KEY".to_owned(), "from-env".to_owned())]),
            false,
        );
        store.apply_variables(&[
            Variable {
                name: "token".to_owned(),
                value: None,
                secret: true,
                disabled: false,
            },
            Variable {
                name: "ignored".to_owned(),
                value: Some("nope".to_owned()),
                secret: false,
                disabled: true,
            },
        ]);

        assert!(store.is_unset_secret("token"));
        assert_eq!(store.get("token"), None);
        assert_eq!(store.get("ignored"), None);
        assert_eq!(
            store.get("process.env.API_KEY").as_deref(),
            Some("from-env")
        );
        assert_eq!(store.get("process.env.MISSING"), None);

        store.set("token", "s3cr3t");
        assert!(!store.is_unset_secret("token"));
        assert!(store.is_secret("token"));
        assert_eq!(store.secret_values(), vec!["s3cr3t"]);
    }
}
