use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::{Request, Response};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::client::conn::{http1, http2};
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpStream, lookup_host};
use tokio::task::JoinSet;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::ClientConfig as TlsConfig;
use tokio_rustls::rustls::pki_types::ServerName;
use url::{Host, Url};

use crate::{HttpError, HttpVersion, PhaseTimings};

/// Head start each address gets before the next one is tried in parallel, as
/// recommended by RFC 8305 (Happy Eyeballs).
const ATTEMPT_DELAY: Duration = Duration::from_millis(250);

/// Failure to get a response over an open [`Connection`].
pub(crate) struct SendError {
    pub(crate) source: hyper::Error,
    /// The connection was closed before anything was written to it, so sending
    /// the request again cannot repeat it.
    pub(crate) unsent: bool,
}

/// An open connection that can carry one request at a time.
pub(crate) enum Connection {
    Http1(http1::SendRequest<Full<Bytes>>),
    Http2(http2::SendRequest<Full<Bytes>>),
}

impl Connection {
    /// Opens a connection to the host in `url`, recording the DNS, TCP, and TLS
    /// phases in `timings`.
    pub(crate) async fn open(
        url: &Url,
        version: HttpVersion,
        tls: &Arc<TlsConfig>,
        timings: &mut PhaseTimings,
    ) -> Result<Self, HttpError> {
        let target = url.host().expect("http(s) URLs always have a host");
        let port = url.port_or_known_default().expect("http(s) has a default");
        let host = target.to_string();

        let addrs = match &target {
            Host::Ipv4(ip) => vec![SocketAddr::from((*ip, port))],
            Host::Ipv6(ip) => vec![SocketAddr::from((*ip, port))],
            Host::Domain(domain) => {
                let started = Instant::now();
                let addrs = lookup_host((*domain, port))
                    .await
                    .map_err(|source| HttpError::Dns {
                        host: host.clone(),
                        source,
                    })?
                    .collect();
                timings.dns = started.elapsed();
                addrs
            }
        };

        let started = Instant::now();
        let connect_error = |source| HttpError::Connect {
            host: host.clone(),
            source,
        };
        let tcp = connect_any(addrs).await.map_err(connect_error)?;
        // Nagle's algorithm would add artificial latency to small requests.
        tcp.set_nodelay(true).map_err(connect_error)?;
        timings.connect = started.elapsed();

        if url.scheme() == "http" {
            return Self::handshake(tcp, version == HttpVersion::Http2).await;
        }

        let started = Instant::now();
        let tls_error = |source| HttpError::Tls {
            host: host.clone(),
            source,
        };
        let server_name = match target {
            Host::Ipv4(ip) => ServerName::from(std::net::IpAddr::from(ip)),
            Host::Ipv6(ip) => ServerName::from(std::net::IpAddr::from(ip)),
            Host::Domain(domain) => ServerName::try_from(domain.to_owned())
                .map_err(|err| tls_error(io::Error::new(io::ErrorKind::InvalidInput, err)))?,
        };
        let stream = TlsConnector::from(Arc::clone(tls))
            .connect(server_name, tcp)
            .await
            .map_err(tls_error)?;
        timings.tls = started.elapsed();

        let http2 = stream.get_ref().1.alpn_protocol() == Some(b"h2");
        if version == HttpVersion::Http2 && !http2 {
            return Err(HttpError::Http2Unsupported { host });
        }
        Self::handshake(stream, http2).await
    }

    async fn handshake<S>(stream: S, http2: bool) -> Result<Self, HttpError>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let io = TokioIo::new(stream);
        // The spawned tasks drive the sockets and end once the sender is
        // dropped. Their errors also reach the request that is in flight.
        if http2 {
            let (sender, connection) = http2::handshake(TokioExecutor::new(), io).await?;
            tokio::spawn(connection);
            Ok(Self::Http2(sender))
        } else {
            let (sender, connection) = http1::handshake(io).await?;
            tokio::spawn(connection);
            Ok(Self::Http1(sender))
        }
    }

    pub(crate) fn is_http2(&self) -> bool {
        matches!(self, Self::Http2(_))
    }

    /// Waits until the previous exchange is finished. Returns `false` if the
    /// connection has been closed and cannot be used again.
    pub(crate) async fn ready(&mut self) -> bool {
        match self {
            Self::Http1(sender) => sender.ready().await.is_ok(),
            Self::Http2(sender) => sender.ready().await.is_ok(),
        }
    }

    pub(crate) async fn send(
        &mut self,
        request: Request<Full<Bytes>>,
    ) -> Result<Response<Incoming>, SendError> {
        let result = match self {
            Self::Http1(sender) => sender.try_send_request(request).await,
            Self::Http2(sender) => sender.try_send_request(request).await,
        };
        result.map_err(|mut err| SendError {
            unsent: err.take_message().is_some(),
            source: err.into_error(),
        })
    }
}

/// Connects to the first address that answers. A new attempt starts as soon as
/// the previous one fails or has been pending for [`ATTEMPT_DELAY`].
async fn connect_any(addrs: Vec<SocketAddr>) -> io::Result<TcpStream> {
    let mut addrs = addrs.into_iter().peekable();
    let mut attempts = JoinSet::new();
    let mut last_error = io::Error::new(io::ErrorKind::NotFound, "host has no addresses");
    loop {
        if let Some(addr) = addrs.next() {
            attempts.spawn(TcpStream::connect(addr));
        }
        tokio::select! {
            finished = attempts.join_next() => match finished {
                Some(Ok(Ok(stream))) => return Ok(stream),
                Some(Ok(Err(err))) => last_error = err,
                Some(Err(err)) => last_error = io::Error::other(err),
                None => return Err(last_error),
            },
            () = tokio::time::sleep(ATTEMPT_DELAY), if addrs.peek().is_some() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn falls_back_to_the_next_address() {
        let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let refused = closed.local_addr().unwrap();
        drop(closed);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let open = listener.local_addr().unwrap();

        let stream = connect_any(vec![refused, open]).await.unwrap();
        assert_eq!(stream.peer_addr().unwrap(), open);

        let err = connect_any(vec![refused]).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::ConnectionRefused);
        assert!(connect_any(Vec::new()).await.is_err());
    }
}
