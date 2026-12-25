//! Canonical request and scenario models parsed from OpenCollection YAML,
//! `curl` commands, and `brunt.yml`.

use std::collections::BTreeMap;

/// HTTP method supported by `brunt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
}

/// Canonical request definition shared across OpenCollection YAML and `curl` inputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestSpec {
    pub name: String,
    pub method: HttpMethod,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructs_request_spec() {
        let req = RequestSpec {
            name: "List Users".into(),
            method: HttpMethod::Get,
            url: "{{host}}/users".into(),
            headers: BTreeMap::new(),
            body: None,
        };
        assert_eq!(req.method, HttpMethod::Get);
    }
}
