use std::io;
use std::time::Duration;

/// Reason a request produced no usable response.
///
/// HTTP error statuses such as 500 are responses, not errors.
#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("could not load TLS configuration: {0}")]
    TlsConfig(#[source] tokio_rustls::rustls::Error),
    #[error("{host} is not an allowed host")]
    HostNotAllowed { host: String },
    #[error("could not resolve {host}: {source}")]
    Dns { host: String, source: io::Error },
    #[error("could not connect to {host}: {source}")]
    Connect { host: String, source: io::Error },
    #[error("TLS handshake with {host} failed: {source}")]
    Tls { host: String, source: io::Error },
    #[error("{host} does not support HTTP/2")]
    Http2Unsupported { host: String },
    #[error("no connection within {0:?}")]
    ConnectTimeout(Duration),
    #[error("no complete response within {0:?}")]
    Timeout(Duration),
    #[error("HTTP exchange failed: {0}")]
    Protocol(#[from] hyper::Error),
    #[error("invalid redirect to {location:?}: {reason}")]
    InvalidRedirect { location: String, reason: String },
    #[error("stopped after {0} redirects")]
    TooManyRedirects(usize),
}
