use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use crate::ErrorKind;
use crate::redact::{redact_body, redact_header, redact_url, redact_values};

/// Most bytes kept of a single body.
const MAX_BODY_BYTES: usize = 16 * 1024;

/// A failed request with enough context to see what went wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureSample {
    /// Time since the start of the test.
    pub at: Duration,
    /// Position of the failed step in the plan.
    pub step: usize,
    pub kind: ErrorKind,
    pub message: String,
    pub request: RequestSample,
    /// Missing if the request failed before a complete response arrived.
    pub response: Option<ResponseSample>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestSample {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: BodySample,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseSample {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: BodySample,
}

/// The beginning of a body as text. Bytes that are not UTF-8 are replaced.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BodySample {
    text: String,
    full_len: usize,
    truncated: bool,
}

impl BodySample {
    /// Copies at most the first 16 KiB of `body`.
    pub fn new(body: &[u8]) -> Self {
        let mut end = body.len().min(MAX_BODY_BYTES);
        if end < body.len() {
            // Do not cut a UTF-8 character (at most 4 bytes) in half.
            while end > MAX_BODY_BYTES - 3 && body[end] & 0b1100_0000 == 0b1000_0000 {
                end -= 1;
            }
        }
        Self {
            text: String::from_utf8_lossy(&body[..end]).into_owned(),
            full_len: body.len(),
            truncated: end < body.len(),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Size of the whole body in bytes, including what was cut off.
    pub fn full_len(&self) -> usize {
        self.full_len
    }

    pub fn is_truncated(&self) -> bool {
        self.truncated
    }
}

impl fmt::Display for BodySample {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// Keeps the most recent failures, with secrets removed before they are stored.
///
/// Redaction covers credentials in headers, URLs, and JSON or form bodies,
/// recognized by name. A secret under an unsuspicious name is only detected if
/// it is passed to [`push_with_secrets`](Self::push_with_secrets).
///
/// Cloning is cheap, because clones share the samples.
#[derive(Debug, Clone)]
pub struct FailureSamples {
    /// Ordered by [`FailureSample::at`].
    samples: VecDeque<Arc<FailureSample>>,
    capacity: usize,
    redact: bool,
}

impl FailureSamples {
    /// Keeps up to `capacity` samples.
    pub fn new(capacity: usize) -> Self {
        Self {
            samples: VecDeque::new(),
            capacity,
            redact: true,
        }
    }

    /// Like [`new`](Self::new), but stores samples with all their secrets.
    pub fn without_redaction(capacity: usize) -> Self {
        Self {
            redact: false,
            ..Self::new(capacity)
        }
    }

    pub fn push(&mut self, sample: FailureSample) {
        self.push_with_secrets(sample, &[]);
    }

    /// Like [`push`](Self::push), but also redacts the values in `secrets`
    /// wherever they appear.
    pub fn push_with_secrets(&mut self, mut sample: FailureSample, secrets: &[&str]) {
        if self.capacity == 0 {
            return;
        }
        if self.redact {
            sample.redact(secrets);
        }
        let position = self.samples.partition_point(|held| held.at <= sample.at);
        self.samples.insert(position, Arc::new(sample));
        self.drop_oldest();
    }

    /// Moves all samples out of `other`, keeping the most recent of both.
    pub fn merge(&mut self, other: &mut Self) {
        for mut sample in other.samples.drain(..) {
            if self.redact && !other.redact {
                Arc::make_mut(&mut sample).redact(&[]);
            }
            self.samples.push_back(sample);
        }
        self.samples
            .make_contiguous()
            .sort_by_key(|sample| sample.at);
        self.drop_oldest();
    }

    /// Samples from oldest to newest.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &FailureSample> + ExactSizeIterator {
        self.samples.iter().map(|sample| &**sample)
    }

    fn drop_oldest(&mut self) {
        let excess = self.samples.len().saturating_sub(self.capacity);
        self.samples.drain(..excess);
    }
}

impl FailureSample {
    fn redact(&mut self, secrets: &[&str]) {
        // Messages can quote URLs, for example of a failed redirect.
        self.message = redact_text(&self.message, secrets);
        self.request.redact(secrets);
        if let Some(response) = &mut self.response {
            response.redact(secrets);
        }
    }
}

impl RequestSample {
    /// Removes credentials like [`FailureSamples::push_with_secrets`].
    pub fn redact(&mut self, secrets: &[&str]) {
        self.url = redact_text(&self.url, secrets);
        redact_message(&mut self.headers, &mut self.body, secrets);
    }
}

impl ResponseSample {
    /// Removes credentials like [`FailureSamples::push_with_secrets`].
    pub fn redact(&mut self, secrets: &[&str]) {
        redact_message(&mut self.headers, &mut self.body, secrets);
    }
}

/// Removes credentials from a text that may quote URLs.
pub fn redact_text(text: &str, secrets: &[&str]) -> String {
    // Names go first: a short secret could otherwise garble them.
    redact_values(&redact_url(text), secrets, false)
}

fn redact_message(headers: &mut [(String, String)], body: &mut BodySample, secrets: &[&str]) {
    let content_type = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map_or("", |(_, value)| value);
    let text = redact_body(content_type, &body.text);
    body.text = redact_values(&text, secrets, body.truncated);
    for (name, value) in headers {
        *value = redact_values(&redact_header(name, value), secrets, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(at: u64) -> FailureSample {
        FailureSample {
            at: Duration::from_secs(at),
            step: 0,
            kind: ErrorKind::HttpStatus,
            message: "HTTP 401 from https://api.test/?token=s3cret".into(),
            request: RequestSample {
                method: "POST".into(),
                url: "https://api.test/login?api_key=s3cret&page=2".into(),
                headers: vec![
                    ("Authorization".into(), "Bearer s3cret".into()),
                    ("Content-Type".into(), "application/json".into()),
                ],
                body: BodySample::new(br#"{"user":"ann","password":"s3cret"}"#),
            },
            response: Some(ResponseSample {
                status: 401,
                headers: vec![("set-cookie".into(), "sid=s3cret; Path=/".into())],
                body: BodySample::new(br#"{"error":"expired","token":"s3cret"}"#),
            }),
        }
    }

    fn times(samples: &FailureSamples) -> Vec<u64> {
        samples.iter().map(|sample| sample.at.as_secs()).collect()
    }

    #[test]
    fn redacts_every_part_by_default() {
        let mut samples = FailureSamples::new(1);
        samples.push(sample(0));
        let stored = format!("{samples:?}");
        assert!(!stored.contains("s3cret"), "{stored}");
        for kept in ["page=2", "application/json", "ann", "expired", "HTTP 401"] {
            assert!(stored.contains(kept), "{kept} missing in {stored}");
        }
    }

    #[test]
    fn redacts_known_secrets_everywhere() {
        let mut samples = FailureSamples::new(1);
        samples.push_with_secrets(sample(0), &["ann", "expired", "page=2"]);
        let stored = format!("{samples:?}");
        for secret in ["ann", "expired", "page=2", "s3cret"] {
            assert!(!stored.contains(secret), "{secret} in {stored}");
        }
    }

    #[test]
    fn keeps_secrets_only_when_asked() {
        let mut raw = FailureSamples::without_redaction(1);
        raw.push(sample(0));
        assert_eq!(raw.iter().next(), Some(&sample(0)));

        let mut redacted = FailureSamples::new(1);
        redacted.merge(&mut raw);
        assert!(!format!("{redacted:?}").contains("s3cret"));
    }

    #[test]
    fn keeps_the_most_recent_samples_across_workers() {
        let mut first = FailureSamples::new(3);
        let mut second = FailureSamples::new(3);
        for at in [1, 4, 5, 8] {
            first.push(sample(at));
        }
        assert_eq!(times(&first), [4, 5, 8]);
        for at in [7, 2] {
            second.push(sample(at));
        }
        assert_eq!(times(&second), [2, 7]);

        first.merge(&mut second);
        assert_eq!(times(&first), [5, 7, 8]);
        assert_eq!(second.iter().len(), 0);

        let mut none = FailureSamples::new(0);
        none.push(sample(1));
        assert_eq!(none.iter().len(), 0);
    }

    #[test]
    fn truncates_large_bodies_between_characters() {
        let small = BodySample::new(b"ok");
        assert_eq!(small.as_str(), "ok");
        assert_eq!((small.full_len(), small.is_truncated()), (2, false));
        assert!(BodySample::new(b"").is_empty() && !small.is_empty());

        for padding in 0..4 {
            let body = "x".repeat(padding) + &"\u{1f980}".repeat(MAX_BODY_BYTES);
            let sample = BodySample::new(body.as_bytes());
            let text = sample.as_str();
            assert!(sample.is_truncated());
            assert_eq!(sample.full_len(), body.len());
            assert!(text.len() <= MAX_BODY_BYTES && text.len() > MAX_BODY_BYTES - 4);
            assert!(body.starts_with(text));
        }
    }
}
