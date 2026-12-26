use std::time::Instant;

use brunt_http::{HeaderMap, HttpError, HttpRequest, HttpResponse, Session};
use brunt_plan::{CompiledStep, PlanError, StepOutcome, VarStore};
use brunt_stats::{BodySample, ErrorKind, RequestSample, ResponseSample};

use crate::EngineError;

/// One virtual user with its own connections, cookies, and variables.
pub(crate) struct VirtualUser {
    pub session: Session,
    pub vars: VarStore,
}

/// What became of one step.
pub(crate) enum Outcome {
    Sent(Box<Exchange>),
    /// The request could not be built, for example because an earlier step
    /// failed and did not set a variable this one needs.
    NotSent(PlanError),
    /// The test was over before the request could be sent.
    TooLate,
}

pub(crate) struct Exchange {
    pub sent: Instant,
    /// When the whole response had arrived or the request had failed.
    pub finished: Instant,
    pub failure: Option<(ErrorKind, String)>,
    request: HttpRequest,
    response: Option<HttpResponse>,
}

impl VirtualUser {
    /// Sends the request of `step`, unless the test `is_over` at that moment.
    pub async fn run(
        &mut self,
        step: &CompiledStep,
        is_over: impl Fn(Instant) -> bool,
    ) -> Result<Outcome, EngineError> {
        let request = match step.prepare(&mut self.vars) {
            Ok((request, _)) => request,
            Err(err) => return Ok(Outcome::NotSent(err)),
        };
        // Decided with the recorded time, so that every request that is sent
        // also counts.
        let sent = Instant::now();
        if is_over(sent) {
            return Ok(Outcome::TooLate);
        }
        let result = self.session.send(request.clone()).await;
        let finished = Instant::now();
        let (response, failure) = match result {
            Ok(response) => {
                let outcome = step.apply_response(&response, &mut self.vars);
                let failure = check(&response, &outcome);
                (Some(response), failure)
            }
            Err(HttpError::HostNotAllowed { host }) => {
                return Err(EngineError::HostNotAllowed { host });
            }
            Err(err) => (None, Some((error_kind(&err), err.to_string()))),
        };
        Ok(Outcome::Sent(Box::new(Exchange {
            sent,
            finished,
            failure,
            request,
            response,
        })))
    }
}

/// Returns why a response counts as a failure, if it does.
fn check(response: &HttpResponse, outcome: &StepOutcome) -> Option<(ErrorKind, String)> {
    let failed = outcome.failed_assertions();
    if !failed.is_empty() {
        let messages: Vec<_> = failed.iter().map(|result| &*result.message).collect();
        return Some((ErrorKind::Assertion, messages.join("; ")));
    }
    // A request that asserts its status, such as a 404, expects that status.
    let asserts_status = outcome.assertions.iter().any(|result| {
        let expression = result.expression.trim();
        matches!(expression, "res.status" | "res.getStatus()")
    });
    let status = response.status;
    let is_error = status.is_client_error() || status.is_server_error();
    (is_error && !asserts_status).then(|| (ErrorKind::HttpStatus, format!("HTTP {status}")))
}

fn error_kind(err: &HttpError) -> ErrorKind {
    match err {
        HttpError::Timeout(_) | HttpError::ConnectTimeout(_) => ErrorKind::Timeout,
        HttpError::Dns { .. } | HttpError::Connect { .. } | HttpError::HostNotAllowed { .. } => {
            ErrorKind::Connect
        }
        HttpError::Tls { .. } | HttpError::TlsConfig(_) | HttpError::Http2Unsupported { .. } => {
            ErrorKind::Tls
        }
        HttpError::Protocol(_)
        | HttpError::InvalidRequest(_)
        | HttpError::InvalidRedirect { .. }
        | HttpError::TooManyRedirects(_) => ErrorKind::Protocol,
    }
}

impl Exchange {
    pub fn samples(&self) -> (RequestSample, Option<ResponseSample>) {
        let request = RequestSample {
            method: self.request.method.to_string(),
            url: self.request.url().to_string(),
            headers: header_pairs(&self.request.headers),
            body: BodySample::new(&self.request.body),
        };
        let response = self.response.as_ref().map(|response| ResponseSample {
            status: response.status.as_u16(),
            headers: header_pairs(&response.headers),
            body: BodySample::new(&response.body),
        });
        (request, response)
    }
}

/// Sample of a step whose request could not be built.
pub(crate) fn unsent_request(step: &CompiledStep) -> RequestSample {
    RequestSample {
        method: step.spec.method.to_string(),
        url: step.spec.url.clone(),
        headers: Vec::new(),
        body: BodySample::default(),
    }
}

fn header_pairs(headers: &HeaderMap) -> Vec<(String, String)> {
    let text = |value: &[u8]| String::from_utf8_lossy(value).into_owned();
    headers
        .iter()
        .map(|(name, value)| (name.to_string(), text(value.as_bytes())))
        .collect()
}
