use std::cmp::Reverse;

use cookie_store::CookieStore;
use http::{HeaderMap, HeaderValue, header};
use url::Url;

/// Cookies belonging to one virtual user.
#[derive(Default)]
pub(crate) struct CookieJar(CookieStore);

impl CookieJar {
    /// Stores every `Set-Cookie` in a response from `url`. Like browsers, it
    /// ignores cookies that are malformed or not allowed for that host.
    pub(crate) fn store(&mut self, headers: &HeaderMap, url: &Url) {
        for value in headers.get_all(header::SET_COOKIE) {
            if let Ok(cookie) = std::str::from_utf8(value.as_bytes()) {
                let _ = self.0.parse(cookie, url);
            }
        }
    }

    /// Adds the cookies matching `url` to `headers`. A cookie the request sets
    /// itself wins over a stored one with the same name.
    pub(crate) fn apply(&self, headers: &mut HeaderMap, url: &Url) {
        let mut stored = self.0.matches(url);
        if stored.is_empty() {
            return;
        }
        // RFC 6265 section 5.4: more specific paths first.
        stored.sort_by_key(|cookie| (Reverse(cookie.path.len()), cookie.name().to_owned()));

        let mut pairs: Vec<Vec<u8>> = headers
            .get_all(header::COOKIE)
            .iter()
            .flat_map(|value| value.as_bytes().split(|byte| *byte == b';'))
            .map(|pair| pair.trim_ascii().to_vec())
            .filter(|pair| !pair.is_empty())
            .collect();
        let explicit = pairs.len();
        for cookie in stored {
            let (name, value) = cookie.name_value();
            let overridden = pairs[..explicit]
                .iter()
                .any(|pair| pair.split(|byte| *byte == b'=').next() == Some(name.as_bytes()));
            if !overridden {
                pairs.push(format!("{name}={value}").into_bytes());
            }
        }
        if let Ok(value) = HeaderValue::from_bytes(&pairs.join(&b"; "[..])) {
            headers.insert(header::COOKIE, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookie_header(set_cookies: &[&str], explicit: Option<&str>, url: &str) -> Option<String> {
        let mut jar = CookieJar::default();
        let mut received = HeaderMap::new();
        for cookie in set_cookies {
            received.append(header::SET_COOKIE, cookie.parse().unwrap());
        }
        jar.store(&received, &Url::parse("https://api.test/v1/login").unwrap());

        let mut headers = HeaderMap::new();
        if let Some(explicit) = explicit {
            headers.insert(header::COOKIE, explicit.parse().unwrap());
        }
        jar.apply(&mut headers, &Url::parse(url).unwrap());
        headers
            .get(header::COOKIE)
            .map(|value| value.to_str().unwrap().to_owned())
    }

    #[test]
    fn sends_only_cookies_matching_the_url() {
        let set = [
            "root=1; Path=/",
            "scoped=2; Path=/v1",
            "safe=3; Path=/; Secure",
        ];
        let sent = |url| cookie_header(&set, None, url);
        assert_eq!(
            sent("https://api.test/v1/me").unwrap(),
            "scoped=2; root=1; safe=3"
        );
        assert_eq!(sent("http://api.test/").unwrap(), "root=1");
        assert_eq!(sent("https://other.test/"), None);
    }

    #[test]
    fn explicit_cookie_wins_over_stored_one() {
        let sent = cookie_header(
            &["sid=jar; Path=/", "lang=en; Path=/"],
            Some("sid=mine"),
            "https://api.test/",
        );
        assert_eq!(sent.unwrap(), "sid=mine; lang=en");
    }

    #[test]
    fn expired_cookie_is_removed() {
        let set = ["sid=1; Path=/", "sid=; Path=/; Max-Age=0"];
        assert_eq!(cookie_header(&set, None, "https://api.test/"), None);
    }
}
