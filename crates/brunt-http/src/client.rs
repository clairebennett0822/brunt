use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::uri::{Authority, PathAndQuery, Scheme};
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode, Uri, Version, header};
use http_body_util::{BodyExt, Full};
use tokio::time::timeout;
use tokio_rustls::rustls::client::Resumption;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::pki_types::CertificateDer;
use tokio_rustls::rustls::{ClientConfig as TlsConfig, RootCertStore};
use url::{Origin, Url};

use crate::connect::Connection;
use crate::cookies::CookieJar;
use crate::redirect::next_request;
use crate::{HttpError, HttpRequest, HttpResponse, PhaseTimings, Redirect};

const USER_AGENT: &str = concat!("brunt/", env!("CARGO_PKG_VERSION"));

/// Which HTTP versions a client may use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HttpVersion {
    /// Negotiate over TLS, preferring HTTP/2. Plain HTTP uses HTTP/1.1.
    #[default]
    Auto,
    Http1,
    /// Require HTTP/2. Plain HTTP uses it with prior knowledge (h2c).
    Http2,
}

/// Settings shared by all sessions of a [`Client`].
///
/// An [`HttpRequest`] can override `timeout` and `max_redirects` for itself.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub version: HttpVersion,
    /// Limit for a whole request, from DNS to the last body byte, including
    /// redirects.
    pub timeout: Duration,
    /// Limit for opening one connection: DNS, TCP, and TLS together.
    pub connect_timeout: Duration,
    /// Redirects to follow before failing. `0` returns redirects as they are.
    pub max_redirects: usize,
    /// Certificate authorities to trust in addition to the system's.
    pub extra_root_certs: Vec<CertificateDer<'static>>,
    /// Hosts that may be contacted besides this machine, or `None` for any.
    /// Redirects to other hosts are not followed either.
    pub allow_hosts: Option<Vec<String>>,
}

impl ClientConfig {
    /// Whether requests may go to `host`, given as in [`Url::host_str`].
    pub fn allows_host(&self, host: &str) -> bool {
        match &self.allow_hosts {
            None => true,
            Some(allowed) => {
                is_this_machine(host) || allowed.iter().any(|name| name.eq_ignore_ascii_case(host))
            }
        }
    }
}

fn is_this_machine(host: &str) -> bool {
    let address = host.trim_start_matches('[').trim_end_matches(']');
    match address.parse::<IpAddr>() {
        Ok(ip) => ip.is_loopback() || ip.is_unspecified(),
        Err(_) => host == "localhost" || host.ends_with(".localhost"),
    }
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            version: HttpVersion::default(),
            timeout: Duration::from_secs(30),
            connect_timeout: Duration::from_secs(10),
            max_redirects: 5,
            extra_root_certs: Vec::new(),
            allow_hosts: None,
        }
    }
}

/// Factory for [`Session`]s. Cloning is cheap.
#[derive(Debug, Clone)]
pub struct Client {
    config: Arc<ClientConfig>,
    tls: TlsConfig,
}

impl Client {
    /// Loads the system's trusted certificates, so create one client and reuse
    /// it instead of creating one per request.
    pub fn new(config: ClientConfig) -> Result<Self, HttpError> {
        let mut roots = RootCertStore::empty();
        // System stores often contain a few unparsable certificates. Skipping
        // them only matters for hosts that depend on one, which then fail the
        // TLS handshake with an unknown issuer.
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        for cert in &config.extra_root_certs {
            roots.add(cert.clone()).map_err(HttpError::TlsConfig)?;
        }
        let mut tls = TlsConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(HttpError::TlsConfig)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        tls.alpn_protocols = match config.version {
            HttpVersion::Auto => vec![b"h2".to_vec(), b"http/1.1".to_vec()],
            HttpVersion::Http1 => vec![b"http/1.1".to_vec()],
            HttpVersion::Http2 => vec![b"h2".to_vec()],
        };
        Ok(Self {
            config: Arc::new(config),
            tls,
        })
    }

    /// Starts a session with no cookies and no open connections.
    pub fn session(&self) -> Session {
        let mut tls = self.tls.clone();
        // A shared cache would let one virtual user resume another's TLS
        // session and skip the full handshake a real new user performs.
        tls.resumption = Resumption::in_memory_sessions(32);
        Session {
            config: Arc::clone(&self.config),
            tls: Arc::new(tls),
            cookies: CookieJar::default(),
            connections: HashMap::new(),
        }
    }
}

/// One virtual user: its cookies and open connections, shared with nobody.
///
/// A session sends one request at a time and keeps one connection per origin.
/// It must be used within a Tokio runtime.
pub struct Session {
    config: Arc<ClientConfig>,
    tls: Arc<TlsConfig>,
    cookies: CookieJar,
    connections: HashMap<Origin, Connection>,
}

impl Session {
    /// Sends `request`, following redirects, and reads the whole response.
    pub async fn send(&mut self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        let limit = request.timeout.unwrap_or(self.config.timeout);
        timeout(limit, self.send_with_redirects(request))
            .await
            .unwrap_or(Err(HttpError::Timeout(limit)))
    }

    async fn send_with_redirects(
        &mut self,
        mut request: HttpRequest,
    ) -> Result<HttpResponse, HttpError> {
        let max_redirects = request.max_redirects.unwrap_or(self.config.max_redirects);
        let mut redirects = Vec::new();
        let mut timings = PhaseTimings::default();
        loop {
            let hop = self.exchange(&request).await?;
            timings += hop.timings;
            self.cookies.store(&hop.headers, request.url());

            let next = if max_redirects == 0 {
                None
            } else {
                next_request(&request, hop.status, &hop.headers)?
            };
            let Some(next) = next else {
                return Ok(HttpResponse {
                    url: request.url().clone(),
                    status: hop.status,
                    version: hop.version,
                    headers: hop.headers,
                    body: hop.body,
                    timings,
                    connection_reused: hop.connection_reused,
                    redirects,
                });
            };
            if redirects.len() == max_redirects {
                return Err(HttpError::TooManyRedirects(max_redirects));
            }
            redirects.push(Redirect {
                url: request.url().clone(),
                status: hop.status,
                headers: hop.headers,
                timings: hop.timings,
            });
            request = next;
        }
    }

    /// Sends one request and reads its response, without following redirects.
    async fn exchange(&mut self, request: &HttpRequest) -> Result<Hop, HttpError> {
        let host = request.url().host_str().unwrap_or_default();
        if !self.config.allows_host(host) {
            return Err(HttpError::HostNotAllowed { host: host.into() });
        }
        let started = Instant::now();
        let mut timings = PhaseTimings::default();
        let origin = request.url().origin();
        let mut headers = request.headers.clone();
        self.cookies.apply(&mut headers, request.url());

        // The connection stays out of the map while in use, so a request that
        // fails, times out, or is cancelled never leaves a broken one behind.
        let mut idle = match self.connections.remove(&origin) {
            Some(mut connection) => connection.ready().await.then_some(connection),
            None => None,
        };
        let (mut connection, connection_reused, sent, response) = loop {
            let (mut connection, reused) = match idle.take() {
                Some(connection) => (connection, true),
                None => (self.connect(request.url(), &mut timings).await?, false),
            };
            let message = encode(request, headers.clone(), connection.is_http2())?;
            let sent = Instant::now();
            match connection.send(message).await {
                Ok(response) => break (connection, reused, sent, response),
                // The idle connection turned out to be closed: open a new one.
                Err(err) if reused && err.unsent => {}
                Err(err) => return Err(err.source.into()),
            }
        };
        timings.ttfb = sent.elapsed();

        let (head, body) = Response::into_parts(response);
        let body = body.collect().await?.to_bytes();
        timings.total = started.elapsed();

        if connection.ready().await {
            self.connections.insert(origin, connection);
        }
        Ok(Hop {
            status: head.status,
            version: head.version,
            headers: head.headers,
            body,
            timings,
            connection_reused,
        })
    }

    async fn connect(
        &self,
        url: &Url,
        timings: &mut PhaseTimings,
    ) -> Result<Connection, HttpError> {
        let limit = self.config.connect_timeout;
        let open = Connection::open(url, self.config.version, &self.tls, timings);
        timeout(limit, open)
            .await
            .unwrap_or(Err(HttpError::ConnectTimeout(limit)))
    }
}

/// Response to a single request, before redirects are considered.
struct Hop {
    status: StatusCode,
    version: Version,
    headers: HeaderMap,
    body: Bytes,
    timings: PhaseTimings,
    connection_reused: bool,
}

/// Builds the message for the wire, adding the headers every client sends.
fn encode(
    request: &HttpRequest,
    mut headers: HeaderMap,
    http2: bool,
) -> Result<Request<Full<Bytes>>, HttpError> {
    let url = request.url();
    let invalid = |err: http::Error| HttpError::InvalidRequest(err.to_string());

    headers.remove(header::TRANSFER_ENCODING);
    headers.remove(header::CONTENT_LENGTH);
    let expects_body = matches!(request.method, Method::POST | Method::PUT | Method::PATCH);
    if expects_body || !request.body.is_empty() {
        headers.insert(header::CONTENT_LENGTH, request.body.len().into());
    }
    headers
        .entry(header::USER_AGENT)
        .or_insert(HeaderValue::from_static(USER_AGENT));
    headers
        .entry(header::ACCEPT)
        .or_insert(HeaderValue::from_static("*/*"));

    let host = match headers.remove(header::HOST) {
        Some(host) => host,
        None => HeaderValue::from_str(&url[url::Position::BeforeHost..url::Position::AfterPort])
            .map_err(|err| invalid(err.into()))?,
    };
    let path = PathAndQuery::try_from(&url[url::Position::BeforePath..url::Position::AfterQuery])
        .map_err(|err| invalid(err.into()))?;
    let uri = if http2 {
        let scheme = if url.scheme() == "https" {
            Scheme::HTTPS
        } else {
            Scheme::HTTP
        };
        let authority = Authority::try_from(host.as_bytes()).map_err(|err| invalid(err.into()))?;
        Uri::builder()
            .scheme(scheme)
            .authority(authority)
            .path_and_query(path)
            .build()
            .map_err(invalid)?
    } else {
        headers.insert(header::HOST, host);
        Uri::from(path)
    };

    let mut message = Request::new(Full::new(request.body.clone()));
    *message.method_mut() = request.method.clone();
    *message.uri_mut() = uri;
    *message.headers_mut() = headers;
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_only_this_machine_and_listed_hosts() {
        let mut config = ClientConfig::default();
        assert!(config.allows_host("api.test"));

        config.allow_hosts = Some(vec!["Staging.test".into()]);
        for host in [
            "staging.test",
            "localhost",
            "api.localhost",
            "127.0.0.1",
            "127.1.2.3",
            "0.0.0.0",
            "[::1]",
        ] {
            assert!(config.allows_host(host), "{host}");
        }
        for host in [
            "api.test",
            "api.staging.test",
            "localhost.test",
            "10.0.0.1",
            "",
        ] {
            assert!(!config.allows_host(host), "{host}");
        }
    }
}
