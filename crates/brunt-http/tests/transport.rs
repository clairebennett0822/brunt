//! End-to-end tests of the transport against local servers.

use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use brunt_http::{
    Bytes, CertificateDer, Client, ClientConfig, HttpError, HttpRequest, HttpVersion, Method,
    StatusCode, Version, header,
};
use http_body_util::Full;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::pki_types::PrivateKeyDer;
use tokio_rustls::rustls::{HandshakeKind, ServerConfig};
use wiremock::matchers::{body_string, header as has_header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn client(config: ClientConfig) -> Client {
    Client::new(config).unwrap()
}

fn get(url: impl AsRef<str>) -> HttpRequest {
    HttpRequest::new(Method::GET, url.as_ref()).unwrap()
}

#[tokio::test]
async fn sends_method_query_headers_and_body() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/orders"))
        .and(query_param("dry", "1"))
        .and(has_header("authorization", "Bearer token"))
        .and(has_header("content-length", "8"))
        .and(body_string(r#"{"id":1}"#))
        .respond_with(
            ResponseTemplate::new(201)
                .insert_header("x-order", "42")
                .set_body_string("created"),
        )
        .mount(&server)
        .await;

    let url = format!("{}/orders?dry=1", server.uri());
    let mut request = HttpRequest::new(Method::POST, &url).unwrap();
    let headers = &mut request.headers;
    headers.insert(header::AUTHORIZATION, "Bearer token".parse().unwrap());
    // A stale length, as in commands copied from a browser, must not be sent.
    headers.insert(header::CONTENT_LENGTH, "999".parse().unwrap());
    request.body = Bytes::from_static(br#"{"id":1}"#);

    let response = client(ClientConfig::default())
        .session()
        .send(request)
        .await
        .unwrap();
    assert_eq!(response.status, StatusCode::CREATED);
    assert_eq!(response.version, Version::HTTP_11);
    assert_eq!(response.headers["x-order"], "42");
    assert_eq!(response.body, "created");

    let received = &server.received_requests().await.unwrap()[0];
    assert_eq!(
        received.headers["host"],
        server.address().to_string().as_str()
    );
    assert!(
        received.headers["user-agent"]
            .to_str()
            .unwrap()
            .starts_with("brunt/")
    );
}

#[tokio::test]
async fn error_statuses_are_responses() {
    let server = MockServer::start().await;
    let mut session = client(ClientConfig::default()).session();
    let response = session.send(get(server.uri())).await.unwrap();
    assert_eq!(response.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn times_each_phase_and_reuses_the_connection() {
    const DELAY: Duration = Duration::from_millis(100);
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_delay(DELAY))
        .mount(&server)
        .await;
    let url = format!("http://localhost:{}/", server.address().port());

    let mut session = client(ClientConfig::default()).session();
    let first = session.send(get(&url)).await.unwrap();
    assert!(!first.connection_reused);
    let timings = first.timings;
    assert!(timings.dns > Duration::ZERO);
    assert!(timings.connect > Duration::ZERO);
    assert_eq!(timings.tls, Duration::ZERO);
    assert!(timings.ttfb >= DELAY);
    assert!(timings.total >= timings.dns + timings.connect + timings.ttfb);

    let second = session.send(get(&url)).await.unwrap();
    assert!(second.connection_reused);
    assert_eq!(second.timings.dns, Duration::ZERO);
    assert_eq!(second.timings.connect, Duration::ZERO);
    assert!(second.timings.ttfb >= DELAY);
}

#[tokio::test]
async fn cookies_stay_within_their_session() {
    let server = MockServer::start().await;
    Mock::given(path("/login"))
        .respond_with(
            ResponseTemplate::new(200)
                .append_header("set-cookie", "sid=abc; Path=/; HttpOnly")
                .append_header("set-cookie", "theme=dark; Path=/"),
        )
        .mount(&server)
        .await;
    Mock::given(path("/me"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;

    let client = client(ClientConfig::default());
    let mut alice = client.session();
    let mut bob = client.session();
    let me = format!("{}/me", server.uri());
    let login = format!("{}/login", server.uri());
    alice.send(get(login)).await.unwrap();
    alice.send(get(&me)).await.unwrap();
    let bobs = bob.send(get(&me)).await.unwrap();
    assert!(!bobs.connection_reused, "sessions must not share sockets");

    let received = server.received_requests().await.unwrap();
    assert_eq!(received[1].headers["cookie"], "sid=abc; theme=dark");
    assert!(!received[2].headers.contains_key("cookie"));
}

#[tokio::test]
async fn follows_redirects_with_cookies_and_summed_timings() {
    const DELAY: Duration = Duration::from_millis(50);
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", "/home")
                .insert_header("set-cookie", "sid=abc; Path=/")
                .set_delay(DELAY),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/home"))
        .and(has_header("cookie", "sid=abc"))
        .respond_with(ResponseTemplate::new(200).set_delay(DELAY))
        .mount(&server)
        .await;

    let login = format!("{}/login", server.uri());
    let mut request = HttpRequest::new(Method::POST, &login).unwrap();
    request.body = Bytes::from_static(b"user=a");
    let mut session = client(ClientConfig::default()).session();
    let response = session.send(request.clone()).await.unwrap();
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.url.path(), "/home");
    assert_eq!(response.redirects.len(), 1);
    assert_eq!(response.redirects[0].status, StatusCode::FOUND);
    assert_eq!(response.redirects[0].url.as_str(), login);
    assert!(response.redirects[0].timings.total >= DELAY);
    assert!(response.timings.total >= DELAY * 2);

    let config = ClientConfig {
        max_redirects: 0,
        ..ClientConfig::default()
    };
    let response = client(config).session().send(request).await.unwrap();
    assert_eq!(response.status, StatusCode::FOUND);
}

#[tokio::test]
async fn stops_at_the_redirect_limit() {
    let server = MockServer::start().await;
    Mock::given(path("/loop"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", "/loop"))
        .mount(&server)
        .await;
    let config = ClientConfig {
        max_redirects: 3,
        ..ClientConfig::default()
    };
    let url = format!("{}/loop", server.uri());
    let err = client(config).session().send(get(url)).await.unwrap_err();
    assert!(matches!(err, HttpError::TooManyRedirects(3)), "{err}");
    assert_eq!(server.received_requests().await.unwrap().len(), 4);
}

#[tokio::test]
async fn does_not_contact_hosts_that_are_not_allowed() {
    let server = MockServer::start().await;
    Mock::given(path("/away"))
        .respond_with(
            ResponseTemplate::new(302).insert_header("location", "http://elsewhere.test/"),
        )
        .mount(&server)
        .await;
    let config = ClientConfig {
        allow_hosts: Some(Vec::new()),
        ..ClientConfig::default()
    };
    let mut session = client(config).session();
    let away = format!("{}/away", server.uri());
    for url in ["http://elsewhere.test/", &away] {
        let err = session.send(get(url)).await.unwrap_err();
        assert!(
            matches!(&err, HttpError::HostNotAllowed { host } if host == "elsewhere.test"),
            "{err}"
        );
    }
}

#[tokio::test]
async fn requests_override_the_redirect_limit() {
    let server = MockServer::start().await;
    for (from, to) in [("/a", "/b"), ("/b", "/c")] {
        Mock::given(path(from))
            .respond_with(ResponseTemplate::new(302).insert_header("location", to))
            .mount(&server)
            .await;
    }
    Mock::given(path("/c"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let config = ClientConfig {
        max_redirects: 1,
        ..ClientConfig::default()
    };
    let mut session = client(config).session();
    let mut request = get(format!("{}/a", server.uri()));

    request.max_redirects = Some(0);
    let response = session.send(request.clone()).await.unwrap();
    assert_eq!(response.status, StatusCode::FOUND);
    assert_eq!(response.headers["location"], "/b");

    request.max_redirects = Some(2);
    let response = session.send(request.clone()).await.unwrap();
    assert_eq!(response.url.path(), "/c");

    // Earlier overrides must not change the session's own limit.
    request.max_redirects = None;
    let err = session.send(request).await.unwrap_err();
    assert!(matches!(err, HttpError::TooManyRedirects(1)), "{err}");
}

#[tokio::test]
async fn speaks_http2_without_tls_when_required() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(body_string("ping"))
        .respond_with(ResponseTemplate::new(200).set_body_string("pong"))
        .mount(&server)
        .await;
    let config = ClientConfig {
        version: HttpVersion::Http2,
        ..ClientConfig::default()
    };
    let mut session = client(config).session();
    let mut request = HttpRequest::new(Method::POST, &server.uri()).unwrap();
    request.body = Bytes::from_static(b"ping");
    let first = session.send(request.clone()).await.unwrap();
    assert_eq!(first.version, Version::HTTP_2);
    assert_eq!(first.body, "pong");
    assert!(session.send(request).await.unwrap().connection_reused);
}

#[tokio::test]
async fn timeout_covers_the_whole_request_and_drops_the_connection() {
    let server = MockServer::start().await;
    Mock::given(path("/slow"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(30)))
        .mount(&server)
        .await;
    let config = ClientConfig {
        timeout: Duration::from_millis(200),
        ..ClientConfig::default()
    };
    let mut session = client(config).session();
    let slow = format!("{}/slow", server.uri());
    let err = session.send(get(slow)).await.unwrap_err();
    assert!(matches!(err, HttpError::Timeout(_)), "{err}");

    let next = session.send(get(server.uri())).await.unwrap();
    assert!(!next.connection_reused);
}

#[tokio::test]
async fn requests_override_the_timeout() {
    const SHORT: Duration = Duration::from_millis(100);
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_delay(SHORT * 5))
        .mount(&server)
        .await;
    let mut request = get(server.uri());

    request.timeout = Some(SHORT);
    let mut session = client(ClientConfig::default()).session();
    let err = session.send(request.clone()).await.unwrap_err();
    assert!(
        matches!(err, HttpError::Timeout(limit) if limit == SHORT),
        "{err}"
    );

    request.timeout = Some(Duration::from_secs(30));
    let config = ClientConfig {
        timeout: SHORT,
        ..ClientConfig::default()
    };
    let response = client(config).session().send(request).await.unwrap();
    assert_eq!(response.status, StatusCode::OK);
}

#[tokio::test]
async fn reconnects_when_the_server_closed_an_idle_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let connections = Arc::new(AtomicUsize::new(0));
    let accepted = Arc::clone(&connections);
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            accepted.fetch_add(1, Ordering::SeqCst);
            let _ = socket.read(&mut [0; 1024]).await.unwrap();
            // Promises keep-alive but closes right after the response.
            socket
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok")
                .await
                .unwrap();
        }
    });

    let mut session = client(ClientConfig::default()).session();
    for expected in 1..=3 {
        let response = session.send(get(&url)).await.unwrap();
        assert_eq!(response.body, "ok");
        assert_eq!(connections.load(Ordering::SeqCst), expected);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn reports_connection_failures() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    drop(listener);
    let mut session = client(ClientConfig::default()).session();
    let err = session.send(get(url)).await.unwrap_err();
    assert!(matches!(err, HttpError::Connect { .. }), "{err}");
}

#[tokio::test]
async fn connect_timeout_covers_a_stalled_tls_handshake() {
    // Accepts TCP through the backlog but never answers the handshake.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("https://{}/", listener.local_addr().unwrap());
    let config = ClientConfig {
        connect_timeout: Duration::from_millis(200),
        ..ClientConfig::default()
    };
    let err = client(config).session().send(get(url)).await.unwrap_err();
    assert!(matches!(err, HttpError::ConnectTimeout(_)), "{err}");
}

#[test]
fn rejects_unsupported_urls() {
    for url in ["users/list", "ftp://api.test/", "http://user:pw@api.test/"] {
        let err = HttpRequest::new(Method::GET, url).unwrap_err();
        assert!(matches!(err, HttpError::InvalidRequest(_)), "{err}");
    }
}

/// Starts an HTTPS server that answers with the kind of TLS handshake used.
async fn tls_server(alpn: &[&[u8]]) -> (String, CertificateDer<'static>) {
    let certified = rcgen::generate_simple_self_signed(["localhost".to_owned()]).unwrap();
    let cert = certified.cert.der().clone();
    let key = PrivateKeyDer::Pkcs8(certified.signing_key.serialize_der().into());
    let mut config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], key)
        .unwrap();
    config.alpn_protocols = alpn.iter().map(|protocol| protocol.to_vec()).collect();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "https://localhost:{}/",
        listener.local_addr().unwrap().port()
    );
    let acceptor = TlsAcceptor::from(Arc::new(config));
    tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(stream) = acceptor.accept(socket).await else {
                    return;
                };
                let session = stream.get_ref().1;
                let http2 = session.alpn_protocol() == Some(b"h2");
                let resumed = session.handshake_kind() == Some(HandshakeKind::Resumed);
                let service = service_fn(move |_| async move {
                    let body = if resumed { "resumed" } else { "full" };
                    let response =
                        hyper::Response::new(Full::new(Bytes::from_static(body.as_bytes())));
                    Ok::<_, Infallible>(response)
                });
                let io = TokioIo::new(stream);
                let _ = if http2 {
                    hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                        .serve_connection(io, service)
                        .await
                } else {
                    hyper::server::conn::http1::Builder::new()
                        .keep_alive(false)
                        .serve_connection(io, service)
                        .await
                };
            });
        }
    });
    (url, cert)
}

fn trusting(cert: CertificateDer<'static>, version: HttpVersion) -> Client {
    client(ClientConfig {
        version,
        extra_root_certs: vec![cert],
        ..ClientConfig::default()
    })
}

#[tokio::test]
async fn negotiates_the_http_version_over_tls() {
    let (url, cert) = tls_server(&[b"h2", b"http/1.1"]).await;
    for (version, expected) in [
        (HttpVersion::Auto, Version::HTTP_2),
        (HttpVersion::Http2, Version::HTTP_2),
        (HttpVersion::Http1, Version::HTTP_11),
    ] {
        let mut session = trusting(cert.clone(), version).session();
        let response = session.send(get(&url)).await.unwrap();
        assert_eq!(response.version, expected);
        assert!(response.timings.tls > Duration::ZERO);
    }

    let (url, cert) = tls_server(&[]).await;
    let auto = trusting(cert.clone(), HttpVersion::Auto);
    let response = auto.session().send(get(&url)).await.unwrap();
    assert_eq!(response.version, Version::HTTP_11);
    let strict = trusting(cert, HttpVersion::Http2);
    let err = strict.session().send(get(&url)).await.unwrap_err();
    assert!(matches!(err, HttpError::Http2Unsupported { .. }), "{err}");
}

#[tokio::test]
async fn rejects_untrusted_certificates() {
    let (url, _) = tls_server(&[]).await;
    let mut session = client(ClientConfig::default()).session();
    let err = session.send(get(url)).await.unwrap_err();
    assert!(matches!(err, HttpError::Tls { .. }), "{err}");
}

#[tokio::test]
async fn tls_sessions_are_resumed_only_within_a_session() {
    let (url, cert) = tls_server(&[b"http/1.1"]).await;
    let client = trusting(cert, HttpVersion::Auto);
    let mut alice = client.session();
    assert_eq!(alice.send(get(&url)).await.unwrap().body, "full");
    assert_eq!(alice.send(get(&url)).await.unwrap().body, "resumed");
    let mut bob = client.session();
    assert_eq!(bob.send(get(&url)).await.unwrap().body, "full");
}
