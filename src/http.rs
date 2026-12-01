//! The one request path. Every generated method ends here, so the rules are written once, the
//! same as `packages/sdk/src/http.ts` in the Node client:
//!
//! 1. `User-Agent`, always.
//! 2. `Idempotency-Key`, passed through on the routes that take one, and refused before a request
//!    is spent when its length is outside 1-256 (UTF-16 units, as the API counts). Never generated
//!    here.
//! 3. The error body, typed, and never a parse error for a body that is not JSON.
//! 4. The rate-limit headers read off every response, and bounded retries that repeat only what is
//!    safe to repeat: a `GET`, or a request carrying an idempotency key.

use std::collections::hash_map::RandomState;
use std::fmt;
use std::future::Future;
use std::hash::{BuildHasher, Hasher};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::Method;
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::client::{RequestOptions, Response};
use crate::error::{
    error_from_response, ApiError, ConnectionError, ConnectionFailure, Error, RateLimit,
    UNKNOWN_ERROR_NAME,
};

/// The shortest and longest `Idempotency-Key` the API accepts, in UTF-16 units.
pub(crate) const MIN_IDEMPOTENCY_KEY: usize = 1;
pub(crate) const MAX_IDEMPOTENCY_KEY: usize = 256;

/// A 429 with one of these names is a quota, not a moment: waiting does not help, so they are
/// never retried.
const QUOTA_429: [&str; 4] = [
    "daily_quota_exceeded",
    "monthly_quota_exceeded",
    "marketing_quota_exceeded",
    "sms_quota_exceeded",
];

pub(crate) type Sleeper =
    Arc<dyn Fn(Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;
pub(crate) type Random = Arc<dyn Fn() -> f64 + Send + Sync>;

pub(crate) fn default_sleep() -> Sleeper {
    Arc::new(|wait| Box::pin(tokio::time::sleep(wait)))
}

/// A uniform number in [0, 1) without a `rand` dependency: std's randomly keyed hasher over a
/// counter and the clock. Good enough for jitter, which is all it is used for.
pub(crate) fn default_random() -> Random {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    Arc::new(|| {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or_default();
        hasher.write_u64(nanos);
        (hasher.finish() >> 11) as f64 / (1u64 << 53) as f64
    })
}

/// What the generated methods share: the key, the policy and the connection pool.
pub(crate) struct Inner {
    pub(crate) api_key: String,
    pub(crate) base_url: String,
    pub(crate) user_agent: String,
    pub(crate) timeout: Duration,
    pub(crate) attempts: u32,
    pub(crate) min_delay: Duration,
    pub(crate) max_delay: Duration,
    pub(crate) http: reqwest::Client,
    pub(crate) sleep: Sleeper,
    pub(crate) random: Random,
}

impl fmt::Debug for Inner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("base_url", &self.base_url)
            .field("user_agent", &self.user_agent)
            .field("timeout", &self.timeout)
            .field("attempts", &self.attempts)
            .finish_non_exhaustive()
    }
}

/// A request body, serialised once, before the first attempt: every attempt sends the same
/// bytes, which is what makes a keyed retry a replay rather than a different payload.
pub(crate) enum Payload {
    Empty,
    Json(Vec<u8>),
    Form(Form),
}

/// A multipart body: plain fields in order, then files (each named after its field).
#[derive(Default)]
pub(crate) struct Form {
    pub(crate) fields: Vec<(&'static str, String)>,
    pub(crate) files: Vec<(&'static str, Vec<u8>)>,
}

/// One generated method's request.
pub(crate) struct Call {
    pub(crate) method: Method,
    pub(crate) path: String,
    pub(crate) query: Vec<(&'static str, String)>,
    pub(crate) payload: Payload,
    pub(crate) idempotent: bool,
}

/// A JSON body.
pub(crate) fn json<B: Serialize + ?Sized>(body: &B) -> Result<Payload, Error> {
    serde_json::to_vec(body)
        .map(Payload::Json)
        .map_err(|error| Error::Encode(error.to_string()))
}

/// `encodeURIComponent`'s rule for one path segment.
pub(crate) fn path_segment(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `application/x-www-form-urlencoded`, as `URLSearchParams` writes it.
fn form_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"*-._".contains(&byte) {
            out.push(byte as char);
        } else if byte == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The query string, sorted by name as Go's `url.Values` writes it, without the `?`.
pub(crate) fn encode_query(pairs: &[(&'static str, String)]) -> String {
    let mut sorted: Vec<&(&str, String)> = pairs.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    sorted
        .iter()
        .map(|(name, value)| format!("{}={}", form_escape(name), form_escape(value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn check_idempotency_key(key: &str) -> Result<(), Error> {
    let units = key.encode_utf16().count();
    if (MIN_IDEMPOTENCY_KEY..=MAX_IDEMPOTENCY_KEY).contains(&units) {
        return Ok(());
    }
    Err(Error::from(ApiError::client(
        400,
        "invalid_idempotency_key",
        format!(
            "Idempotency-Key must be between {MIN_IDEMPOTENCY_KEY} and {MAX_IDEMPOTENCY_KEY} characters."
        ),
    )))
}

fn integer_header(headers: &HeaderMap, name: &str) -> Option<i64> {
    let raw = headers.get(name)?.to_str().ok()?.trim();
    let value: f64 = raw.parse().ok()?;
    value.is_finite().then_some(value as i64)
}

/// The three headers, or `None` when the response is not the API's.
fn read_rate_limit(headers: &HeaderMap) -> Option<RateLimit> {
    Some(RateLimit {
        limit: integer_header(headers, "ratelimit-limit")?,
        remaining: integer_header(headers, "ratelimit-remaining")?,
        reset_seconds: integer_header(headers, "ratelimit-reset")?,
        retry_after_seconds: integer_header(headers, "retry-after"),
    })
}

fn text_header(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

struct Answer {
    status: u16,
    headers: HeaderMap,
    body: Vec<u8>,
}

fn multipart(form: &Form, boundary: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, value) in &form.fields {
        out.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    for (name, content) in &form.files {
        out.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        out.extend_from_slice(content);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    out
}

impl Inner {
    /// Sends one call, retrying what is safe to retry, and decodes a 2xx body.
    pub(crate) async fn send<T: DeserializeOwned>(
        &self,
        call: Call,
        options: Option<RequestOptions>,
    ) -> Result<Response<T>, Error> {
        let options = options.unwrap_or_default();
        let key = if call.idempotent {
            options.idempotency_key
        } else {
            None
        };
        if let Some(key) = &key {
            check_idempotency_key(key)?;
        }
        let timeout = options.timeout.unwrap_or(self.timeout);

        let mut target = format!("{}{}", self.base_url, call.path);
        let query = encode_query(&call.query);
        if !query.is_empty() {
            target.push('?');
            target.push_str(&query);
        }

        let mut headers = HeaderMap::new();
        let bearer = HeaderValue::from_str(&format!("Bearer {}", self.api_key))
            .map_err(|_| Error::Config("the API key is not a valid header value".to_owned()))?;
        headers.insert(reqwest::header::AUTHORIZATION, bearer);
        let agent = HeaderValue::from_str(&self.user_agent)
            .map_err(|_| Error::Config("the User-Agent is not a valid header value".to_owned()))?;
        headers.insert(reqwest::header::USER_AGENT, agent);
        headers.insert(
            reqwest::header::ACCEPT,
            HeaderValue::from_static("application/json"),
        );
        let payload = match call.payload {
            Payload::Empty => None,
            Payload::Json(bytes) => {
                headers.insert(
                    reqwest::header::CONTENT_TYPE,
                    HeaderValue::from_static("application/json"),
                );
                Some(bytes)
            }
            Payload::Form(form) => {
                let boundary = format!("rasket-{:016x}", ((self.random)() * 1.8e19) as u64);
                let content_type =
                    HeaderValue::from_str(&format!("multipart/form-data; boundary={boundary}"))
                        .map_err(|_| Error::Encode("bad multipart boundary".to_owned()))?;
                headers.insert(reqwest::header::CONTENT_TYPE, content_type);
                Some(multipart(&form, &boundary))
            }
        };
        if let Some(key) = &key {
            let value = HeaderValue::from_str(key).map_err(|_| {
                Error::from(ApiError::client(
                    400,
                    "invalid_idempotency_key",
                    "Idempotency-Key must be a valid header value.",
                ))
            })?;
            headers.insert("idempotency-key", value);
        }

        let repeatable = call.method == Method::GET || key.is_some();
        let mut attempt: u32 = 1;
        loop {
            let result = self
                .attempt(&call.method, &target, &headers, payload.as_deref(), timeout)
                .await;
            let failure: Error;
            let mut answer_for_retry: Option<(u16, HeaderMap, String)> = None;
            match result {
                Ok(answer) if (200..300).contains(&answer.status) => return decode(answer),
                Ok(answer) => {
                    let error = error_from_response(
                        answer.status,
                        &answer.body,
                        text_header(&answer.headers, "x-request-id"),
                        read_rate_limit(&answer.headers),
                    );
                    answer_for_retry = Some((answer.status, answer.headers, error.name.clone()));
                    failure = Error::from(error);
                }
                Err(error) => failure = Error::Connection(error),
            }
            if !repeatable || attempt >= self.attempts {
                return Err(failure);
            }
            let wait = match &answer_for_retry {
                None => self.backoff(attempt),
                Some((status, headers, name)) => {
                    match self.retry_delay(attempt, *status, headers, name) {
                        Some(wait) => wait,
                        None => return Err(failure),
                    }
                }
            };
            (self.sleep)(wait).await;
            attempt += 1;
        }
    }

    /// How long to wait before the next try, or `None` to stop now.
    ///
    /// Retried: 429 that is not a quota; 5xx except 501; and 409 `concurrent_idempotent_requests`,
    /// which on a keyed send means the first attempt is still running. `retry-after` wins when
    /// present and is refused rather than capped above the ceiling. Everything else is
    /// exponential backoff with full jitter.
    fn retry_delay(
        &self,
        attempt: u32,
        status: u16,
        headers: &HeaderMap,
        name: &str,
    ) -> Option<Duration> {
        let retryable = (status == 429 && !QUOTA_429.contains(&name))
            || (status >= 500 && status != 501)
            || (status == 409 && name == "concurrent_idempotent_requests");
        if !retryable {
            return None;
        }
        if let Some(after) = integer_header(headers, "retry-after") {
            let wait = Duration::from_secs(after.max(0) as u64);
            return (wait <= self.max_delay).then_some(wait);
        }
        Some(self.backoff(attempt))
    }

    /// Full jitter: uniformly random between 0 and the capped exponential ceiling.
    fn backoff(&self, attempt: u32) -> Duration {
        let exponent = attempt.saturating_sub(1).min(30) as i32;
        let ceiling =
            (self.min_delay.as_secs_f64() * 2f64.powi(exponent)).min(self.max_delay.as_secs_f64());
        let millis = ((self.random)() * ceiling * 1000.0).floor();
        Duration::from_millis(millis as u64)
    }

    async fn attempt(
        &self,
        method: &Method,
        target: &str,
        headers: &HeaderMap,
        payload: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<Answer, ConnectionError> {
        let mut request = self
            .http
            .request(method.clone(), target)
            .headers(headers.clone());
        if let Some(payload) = payload {
            request = request.body(payload.to_vec());
        }
        let exchange = async {
            let response = request.send().await?;
            let status = response.status().as_u16();
            let headers = response.headers().clone();
            let body = response.bytes().await?;
            Ok::<Answer, reqwest::Error>(Answer {
                status,
                headers,
                body: body.to_vec(),
            })
        };
        match tokio::time::timeout(timeout, exchange).await {
            Err(_) => Err(ConnectionError {
                reason: ConnectionFailure::Timeout,
                message: format!("No response within {} ms.", timeout.as_millis()),
                cause: None,
            }),
            Ok(Err(error)) if error.is_timeout() => Err(ConnectionError {
                reason: ConnectionFailure::Timeout,
                message: format!("No response within {} ms.", timeout.as_millis()),
                cause: Some(Box::new(error)),
            }),
            Ok(Err(error)) => Err(ConnectionError {
                reason: ConnectionFailure::Network,
                message: format!("Could not reach {target}: {error}"),
                cause: Some(Box::new(error)),
            }),
            Ok(Ok(answer)) => Ok(answer),
        }
    }
}

fn decode<T: DeserializeOwned>(answer: Answer) -> Result<Response<T>, Error> {
    let request_id = text_header(&answer.headers, "x-request-id");
    let rate_limit = read_rate_limit(&answer.headers);
    match serde_json::from_slice::<T>(&answer.body) {
        Ok(body) => Ok(Response {
            body,
            rate_limit,
            idempotent_replayed: text_header(&answer.headers, "idempotent-replayed").as_deref()
                == Some("true"),
            etag: text_header(&answer.headers, "etag"),
            request_id,
        }),
        Err(error) => {
            let message = if serde_json::from_slice::<serde_json::Value>(&answer.body).is_ok() {
                format!(
                    "The server answered {} with a body this client could not read: {error}",
                    answer.status
                )
            } else {
                format!(
                    "The server answered {} with a body that is not JSON.",
                    answer.status
                )
            };
            let mut api = ApiError::unknown(answer.status, message, request_id, rate_limit);
            api.name = UNKNOWN_ERROR_NAME.to_owned();
            Err(Error::from(api))
        }
    }
}
