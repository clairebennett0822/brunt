//! Single shared HTTP/1.1 & HTTP/2 transport used by both `brunt send` and
//! `brunt load` so debugging and load testing always execute identically.
//!
//! A [`Client`] holds the immutable configuration and is cheap to clone. Each
//! virtual user opens its own [`Session`], which owns that user's cookies,
//! connections, and TLS session cache.
//!
//! ```no_run
//! use brunt_http::{Client, ClientConfig, HttpRequest, Method};
//!
//! # async fn demo() -> Result<(), brunt_http::HttpError> {
//! let client = Client::new(ClientConfig::default())?;
//! let mut session = client.session();
//! let request = HttpRequest::new(Method::GET, "https://example.com/users")?;
//! let response = session.send(request).await?;
//! println!("{} in {:?}", response.status, response.timings.total);
//! # Ok(())
//! # }
//! ```

mod client;
mod connect;
mod cookies;
mod error;
mod message;
mod redirect;
mod timing;

pub use client::{Client, ClientConfig, HttpVersion, Session};
pub use error::HttpError;
pub use message::{HttpRequest, HttpResponse, Redirect};
pub use timing::PhaseTimings;

pub use bytes::Bytes;
pub use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Version, header};
pub use tokio_rustls::rustls::pki_types::CertificateDer;
pub use url::Url;
