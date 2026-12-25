use bytes::Bytes;
use http::{HeaderMap, Method, StatusCode, header};

use crate::{HttpError, HttpRequest};

/// Returns the request that follows a redirect response to `request`, or
/// `None` if the response is not a redirect.
pub(crate) fn next_request(
    request: &HttpRequest,
    status: StatusCode,
    headers: &HeaderMap,
) -> Result<Option<HttpRequest>, HttpError> {
    if !matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
        return Ok(None);
    }
    let Some(location) = headers.get(header::LOCATION) else {
        return Ok(None);
    };
    let location = String::from_utf8_lossy(location.as_bytes());
    let invalid = |reason: String| HttpError::InvalidRedirect {
        location: location.to_string(),
        reason,
    };
    let url = request
        .url()
        .join(&location)
        .map_err(|err| invalid(err.to_string()))?;
    let mut next = request.with_url(url).map_err(invalid)?;

    let becomes_get = match status {
        StatusCode::SEE_OTHER => !matches!(next.method, Method::GET | Method::HEAD),
        StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND => next.method == Method::POST,
        _ => false,
    };
    if becomes_get {
        next.method = Method::GET;
        next.body = Bytes::new();
        for name in [
            header::CONTENT_TYPE,
            header::CONTENT_ENCODING,
            header::CONTENT_LANGUAGE,
            header::CONTENT_LOCATION,
        ] {
            next.headers.remove(name);
        }
    }
    if next.url().origin() != request.url().origin() {
        // Never leak credentials meant for one origin to another.
        for name in [
            header::AUTHORIZATION,
            header::COOKIE,
            header::HOST,
            header::PROXY_AUTHORIZATION,
        ] {
            next.headers.remove(name);
        }
    }
    Ok(Some(next))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn follow(method: Method, status: u16, location: &str) -> Result<HttpRequest, HttpError> {
        let mut request = HttpRequest::new(method, "https://api.test/v1/orders?page=1").unwrap();
        request.body = Bytes::from_static(b"{}");
        for (name, value) in [
            (header::AUTHORIZATION, "Bearer secret"),
            (header::COOKIE, "sid=1"),
            (header::HOST, "virtual.test"),
            (header::CONTENT_TYPE, "application/json"),
        ] {
            request.headers.insert(name, value.parse().unwrap());
        }
        let mut headers = HeaderMap::new();
        headers.insert(header::LOCATION, location.parse().unwrap());
        let status = StatusCode::from_u16(status).unwrap();
        next_request(&request, status, &headers).map(|next| next.expect("a redirect"))
    }

    #[test]
    fn rewrites_method_like_browsers() {
        for (method, status, expected) in [
            (Method::POST, 301, Method::GET),
            (Method::POST, 302, Method::GET),
            (Method::PUT, 302, Method::PUT),
            (Method::PUT, 303, Method::GET),
            (Method::HEAD, 303, Method::HEAD),
            (Method::POST, 307, Method::POST),
            (Method::POST, 308, Method::POST),
        ] {
            let next = follow(method.clone(), status, "/next").unwrap();
            assert_eq!(next.method, expected, "{method} {status}");
            let dropped_body = method != expected;
            assert_eq!(next.body.is_empty(), dropped_body, "{method} {status}");
            assert_eq!(
                next.headers.contains_key(header::CONTENT_TYPE),
                !dropped_body
            );
        }
    }

    #[test]
    fn keeps_credentials_on_the_same_origin_only() {
        let same = follow(Method::GET, 302, "../v2/orders").unwrap();
        assert_eq!(same.url().as_str(), "https://api.test/v2/orders");
        assert!(same.headers.contains_key(header::AUTHORIZATION));

        for other in [
            "https://evil.test/",
            "http://api.test/",
            "https://api.test:8443/",
        ] {
            let next = follow(Method::GET, 302, other).unwrap();
            for name in [header::AUTHORIZATION, header::COOKIE, header::HOST] {
                assert!(!next.headers.contains_key(&name), "{name} sent to {other}");
            }
        }
    }

    #[test]
    fn rejects_unusable_locations() {
        for location in ["ftp://api.test/", "https://user:pw@api.test/", "http://["] {
            let err = follow(Method::GET, 302, location).unwrap_err();
            assert!(matches!(err, HttpError::InvalidRedirect { .. }), "{err}");
        }
    }

    #[test]
    fn response_without_location_is_final() {
        let request = HttpRequest::new(Method::GET, "https://api.test/").unwrap();
        let next = next_request(&request, StatusCode::FOUND, &HeaderMap::new());
        assert_eq!(next.unwrap(), None);
    }
}
