use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, Method, StatusCode, Version};
use url::Url;

use crate::{HttpError, PhaseTimings};

/// A fully resolved request: no templates, inherited auth, or variables left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: Method,
    url: Url,
    /// Headers to send. `Content-Length` and `Transfer-Encoding` are ignored
    /// because the transport derives the framing from `body`.
    pub headers: HeaderMap,
    pub body: Bytes,
    /// Overrides [`ClientConfig::timeout`](crate::ClientConfig::timeout) for
    /// this request. The client's connect timeout still applies.
    pub timeout: Option<Duration>,
    /// Overrides [`ClientConfig::max_redirects`](crate::ClientConfig::max_redirects)
    /// for this request. `Some(0)` returns a redirect as it is.
    pub max_redirects: Option<usize>,
}

impl HttpRequest {
    /// Creates a request without headers, body, or overrides.
    ///
    /// Fails unless `url` is an absolute `http` or `https` URL. Credentials in
    /// the URL are rejected rather than silently dropped.
    pub fn new(method: Method, url: &str) -> Result<Self, HttpError> {
        let url = Url::parse(url)
            .map_err(|err| HttpError::InvalidRequest(format!("{err} in URL {url:?}")))?;
        check_url(&url).map_err(HttpError::InvalidRequest)?;
        Ok(Self {
            method,
            url,
            headers: HeaderMap::new(),
            body: Bytes::new(),
            timeout: None,
            max_redirects: None,
        })
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    /// Same request aimed at `url`, or the reason `url` cannot be requested.
    pub(crate) fn with_url(&self, url: Url) -> Result<Self, String> {
        check_url(&url)?;
        Ok(Self {
            url,
            ..self.clone()
        })
    }
}

fn check_url(url: &Url) -> Result<(), String> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!("unsupported URL scheme {:?}", url.scheme()));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("credentials in the URL are not supported, use an Authorization header".into());
    }
    Ok(())
}

/// A complete response with its body read into memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    /// URL that produced this response, after any redirects.
    pub url: Url,
    pub status: StatusCode,
    pub version: Version,
    pub headers: HeaderMap,
    /// Body bytes as received; `Content-Encoding` is not decoded.
    pub body: Bytes,
    /// Everything the caller waited for, summed over all redirects.
    pub timings: PhaseTimings,
    /// Whether the final request went over an already open connection.
    pub connection_reused: bool,
    /// Redirects followed to get here, oldest first.
    pub redirects: Vec<Redirect>,
}

/// A redirect response that was followed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redirect {
    pub url: Url,
    pub status: StatusCode,
    pub headers: HeaderMap,
    /// Timings of this hop alone.
    pub timings: PhaseTimings,
}
