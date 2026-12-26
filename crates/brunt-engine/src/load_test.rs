use std::path::Path;
use std::time::Duration;

use brunt_http::Client;
use brunt_plan::{CompiledStep, ExecutionPlan};
use brunt_stats::{ErrorKind, RequestSample, ResponseSample, redact_text};

use crate::user::{Outcome, VirtualUser};
use crate::{EngineError, LoadConfig};

/// A load test that is ready to start.
#[derive(Debug)]
pub struct LoadTest {
    pub(crate) plan: ExecutionPlan,
    pub(crate) config: LoadConfig,
    client: Client,
    /// Secrets known before the test starts.
    secrets: Vec<String>,
}

/// Outcome of sending one step outside of a load test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replay {
    pub latency: Duration,
    /// Why this would count as a failure in a load test, if it would.
    pub failure: Option<(ErrorKind, String)>,
    pub request: RequestSample,
    /// Missing if the request failed before a complete response arrived.
    pub response: Option<ResponseSample>,
}

impl LoadTest {
    /// Checks the settings and that every known host of `plan` is allowed.
    ///
    /// Hosts that depend on a response are checked before a request is sent to
    /// them, as are redirects. Reaching one that is not allowed aborts the test.
    pub fn new(plan: ExecutionPlan, mut config: LoadConfig) -> Result<Self, EngineError> {
        config.validate()?;
        if plan.steps.is_empty() {
            return Err(EngineError::InvalidConfig("the plan has no steps"));
        }
        let mut allowed = config.client.allow_hosts.take().unwrap_or_default();
        allowed.extend(plan.allow_hosts.iter().cloned());
        config.client.allow_hosts = Some(allowed);
        let hosts = plan.target_hosts();
        if let Some(host) = hosts.into_iter().find(|h| !config.client.allows_host(h)) {
            return Err(EngineError::HostNotAllowed { host });
        }
        let client = Client::new(config.client.clone()).map_err(EngineError::Client)?;
        Ok(Self {
            secrets: plan.secret_values(&plan.initial_vars),
            plan,
            config,
            client,
        })
    }

    /// The measured steps, in order.
    pub fn steps(&self) -> &[CompiledStep] {
        &self.plan.steps
    }

    /// Sends the step defined in the file `source` once.
    ///
    /// A new virtual user first runs the setup and all steps before it, because
    /// the step may need their cookies and variables.
    pub async fn replay(&self, source: &Path) -> Result<Replay, EngineError> {
        let steps = &self.plan.steps;
        let index = steps
            .iter()
            .position(|step| step.source_path() == Some(source))
            .ok_or_else(|| EngineError::UnknownStep(source.into()))?;
        let mut user = self.ready_user().await?;
        for step in &steps[..index] {
            user.run(step, |_| false).await?;
        }
        let exchange = match user.run(&steps[index], |_| false).await? {
            Outcome::Sent(exchange) => exchange,
            Outcome::NotSent(err) => {
                return Err(EngineError::NothingToSend {
                    step: steps[index].name().to_owned(),
                    message: self.redact(&err.to_string(), &user),
                });
            }
            Outcome::TooLate => unreachable!("a replay has no deadline"),
        };
        let (mut request, mut response) = exchange.samples();
        if self.config.redact {
            let secrets = self.secrets(&user);
            request.redact(&secrets);
            if let Some(response) = &mut response {
                response.redact(&secrets);
            }
        }
        Ok(Replay {
            latency: exchange.finished - exchange.sent,
            failure: exchange
                .failure
                .map(|(kind, message)| (kind, self.redact(&message, &user))),
            request,
            response,
        })
    }

    /// Creates a virtual user and runs the setup steps with it.
    pub(crate) async fn ready_user(&self) -> Result<VirtualUser, EngineError> {
        let mut user = VirtualUser {
            session: self.client.session(),
            vars: self.plan.new_vu_state(),
        };
        for step in &self.plan.setup {
            self.run_setup_step(&mut user, step).await?;
        }
        Ok(user)
    }

    async fn run_setup_step(
        &self,
        user: &mut VirtualUser,
        step: &CompiledStep,
    ) -> Result<(), EngineError> {
        let message = match user.run(step, |_| false).await? {
            Outcome::Sent(exchange) => match exchange.failure {
                Some((_, message)) => message,
                None => return Ok(()),
            },
            Outcome::NotSent(err) => err.to_string(),
            Outcome::TooLate => unreachable!("the setup has no deadline"),
        };
        Err(EngineError::Setup {
            step: step.name().to_owned(),
            message: self.redact(&message, user),
        })
    }

    /// All secrets known to `user`.
    pub(crate) fn secrets<'a>(&'a self, user: &'a VirtualUser) -> Vec<&'a str> {
        let mut secrets = user.vars.secret_values();
        secrets.extend(self.secrets.iter().map(String::as_str));
        secrets
    }

    pub(crate) fn redact(&self, message: &str, user: &VirtualUser) -> String {
        if self.config.redact {
            redact_text(message, &self.secrets(user))
        } else {
            message.to_owned()
        }
    }
}
