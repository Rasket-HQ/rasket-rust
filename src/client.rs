//! The client's configuration: the builder, per-call options and what every call returns.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use crate::error::{Error, RateLimit};
use crate::http::{default_random, default_sleep, Inner, Random, Sleeper};

/// Defaults for the per-attempt timeout and the retry policy.
pub(crate) const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const DEFAULT_ATTEMPTS: u32 = 3;
pub(crate) const DEFAULT_MIN_DELAY: Duration = Duration::from_millis(500);
pub(crate) const DEFAULT_MAX_DELAY: Duration = Duration::from_secs(8);
const USER_AGENT_PREFIX: &str = "rasket-rust/";

pub use crate::generated::resources::Client;

/// What every method returns on success.
#[derive(Debug, Clone, PartialEq)]
pub struct Response<T> {
    /// The parsed JSON body. For a list route it is the `{ object, has_more, data }` envelope.
    pub body: T,
    /// `None` only when the answer did not come from the API.
    pub rate_limit: Option<RateLimit>,
    /// `x-request-id`. Quote it when asking about a request.
    pub request_id: Option<String>,
    /// True when this is the original response to an earlier request with the same key.
    pub idempotent_replayed: bool,
    /// The `ETag` header, when the API sent one.
    pub etag: Option<String>,
}

/// Options for one call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestOptions {
    pub(crate) idempotency_key: Option<String>,
    pub(crate) timeout: Option<Duration>,
}

impl RequestOptions {
    /// No options.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sends an `Idempotency-Key`: 1-256 characters, scoped to the team, remembered for 24 hours.
    /// Only the routes that declare the header send it; on any other it is ignored. A keyed
    /// request is safe to retry, so the client retries it.
    pub fn idempotency_key(mut self, key: impl Into<String>) -> Self {
        self.idempotency_key = Some(key.into());
        self
    }

    /// Overrides the client's per-attempt timeout for this call.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }
}

/// Builds a [`Client`]: `Client::builder(api_key)...build()`.
pub struct ClientBuilder {
    api_key: String,
    base_url: String,
    user_agent: Option<String>,
    timeout: Duration,
    attempts: u32,
    min_delay: Duration,
    max_delay: Duration,
    http: Option<reqwest::Client>,
    sleep: Option<Sleeper>,
    random: Option<Random>,
}

impl fmt::Debug for ClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientBuilder")
            .field("base_url", &self.base_url)
            .field("user_agent", &self.user_agent)
            .field("timeout", &self.timeout)
            .field("attempts", &self.attempts)
            .finish_non_exhaustive()
    }
}

impl ClientBuilder {
    /// The origin, or origin plus prefix. A deployment host takes the prefix:
    /// `https://<deployment-host>/api/v1`. A trailing slash is dropped.
    pub fn base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_owned();
        self
    }

    /// Appended to the client's own agent (`rasket-rust/<version> acme-billing/1.0`). It never
    /// replaces it.
    pub fn user_agent(mut self, extra: impl Into<String>) -> Self {
        let extra = extra.into();
        let trimmed = extra.trim();
        self.user_agent = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        self
    }

    /// The time one attempt may take, answer body included. Default 30 s.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The retry policy: total tries including the first (1 disables retrying), the base of the
    /// exponential backoff, and the ceiling on any single wait. A `retry-after` above the ceiling
    /// is not waited for: the error is returned at once with the header on it.
    pub fn retry(mut self, attempts: u32, min_delay: Duration, max_delay: Duration) -> Self {
        self.attempts = attempts.max(1);
        self.min_delay = min_delay;
        self.max_delay = max_delay.max(min_delay);
        self
    }

    /// The `reqwest::Client` requests go through. Its own timeout should be unset or longer than
    /// the per-attempt timeout, which this client applies itself.
    pub fn http_client(mut self, http: reqwest::Client) -> Self {
        self.http = Some(http);
        self
    }

    #[cfg(test)]
    pub(crate) fn hooks(mut self, sleep: Sleeper, random: Random) -> Self {
        self.sleep = Some(sleep);
        self.random = Some(random);
        self
    }

    /// The client, or [`Error::Config`] for an empty key or a base URL that is not http(s).
    pub fn build(self) -> Result<Client, Error> {
        if self.api_key.is_empty() {
            return Err(Error::Config("an API key is required".to_owned()));
        }
        if !(self.base_url.starts_with("https://") || self.base_url.starts_with("http://")) {
            return Err(Error::Config(format!(
                "the base URL must start with https:// or http://, not {:?}",
                self.base_url
            )));
        }
        let http = match self.http {
            Some(http) => http,
            None => reqwest::Client::builder().build().map_err(|error| {
                Error::Config(format!("could not build an HTTP client: {error}"))
            })?,
        };
        let user_agent = match self.user_agent {
            Some(extra) => format!("{USER_AGENT_PREFIX}{} {extra}", crate::VERSION),
            None => format!("{USER_AGENT_PREFIX}{}", crate::VERSION),
        };
        Ok(Client::from_inner(Arc::new(Inner {
            api_key: self.api_key,
            base_url: self.base_url,
            user_agent,
            timeout: self.timeout,
            attempts: self.attempts,
            min_delay: self.min_delay,
            max_delay: self.max_delay,
            http,
            sleep: self.sleep.unwrap_or_else(default_sleep),
            random: self.random.unwrap_or_else(default_random),
        })))
    }
}

impl Client {
    /// A builder for the API key (`rk_…`), sent as `Authorization: Bearer`.
    pub fn builder(api_key: impl Into<String>) -> ClientBuilder {
        ClientBuilder {
            api_key: api_key.into(),
            base_url: crate::DEFAULT_BASE_URL.to_owned(),
            user_agent: None,
            timeout: DEFAULT_TIMEOUT,
            attempts: DEFAULT_ATTEMPTS,
            min_delay: DEFAULT_MIN_DELAY,
            max_delay: DEFAULT_MAX_DELAY,
            http: None,
            sleep: None,
            random: None,
        }
    }

    /// A client with every default, for the API key.
    pub fn new(api_key: impl Into<String>) -> Result<Client, Error> {
        Self::builder(api_key).build()
    }
}
