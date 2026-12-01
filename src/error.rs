//! Errors, the same shape as the Node client's `RasketApiError` and the Go client's `APIError`.

use std::fmt;

use serde::Deserialize;
use serde_json::Value;

/// The rate-limit headers the API sets on every response, plus `retry-after`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimit {
    /// `ratelimit-limit`: requests per second, per team.
    pub limit: i64,
    /// `ratelimit-remaining`: tokens left after this request.
    pub remaining: i64,
    /// `ratelimit-reset`: seconds until the bucket is full again.
    pub reset_seconds: i64,
    /// `retry-after`, present only on a 429.
    pub retry_after_seconds: Option<i64>,
}

/// One entry of the `errors` array a validation error may carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationIssue {
    /// The field the issue is about.
    pub path: String,
    /// What is wrong with it.
    pub message: String,
}

/// `details` on the 403 a send gets while its region is still in our sending sandbox.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SandboxRefusal {
    /// The address that was refused.
    pub recipient: String,
    /// The sending region.
    pub region: String,
    /// Who the sandbox delivers to.
    pub allowed: Vec<String>,
}

/// `details` on a refusal whose answer is a different surface. `next` is `"checkout"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextStepRefusal {
    /// Where to go next.
    pub next: String,
}

/// One pre-send check's verdict.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct EmailCheckResult {
    /// The check.
    pub code: String,
    /// `pass`, `warn` or `fail`.
    pub status: String,
    /// A short title.
    pub title: String,
    /// What it found.
    pub message: String,
    /// The block the finding is about, when there is one.
    #[serde(default)]
    pub block_id: Option<String>,
}

/// `details` on the 422 a broadcast send gets when its content fails a pre-send check. Send again
/// with `acknowledge_checks` to send anyway.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ChecksRefusal {
    /// Every check's verdict.
    pub checks: Vec<EmailCheckResult>,
}

/// What the `details` field of an error may be. A shape this client does not know is dropped
/// rather than half-typed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorDetails {
    /// The sending sandbox refused a recipient.
    Sandbox(SandboxRefusal),
    /// The answer is a different surface.
    NextStep(NextStepRefusal),
    /// The content failed a pre-send check.
    Checks(ChecksRefusal),
}

/// Who refused: the API, or this client on its own before any request was spent (an
/// `Idempotency-Key` outside 1-256 characters, `before` on a paging walk, a listed item without
/// an id).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorSource {
    /// The API answered.
    Server,
    /// This client refused.
    Client,
}

/// The `name` of an error whose body was not a Rasket error body.
pub const UNKNOWN_ERROR_NAME: &str = "unknown_error";

/// The API refusing a request, or answering with something that was not a Rasket response.
/// `name` is the stable vocabulary value ([`crate::error_names`]) and is what a caller branches
/// on. A name newer than this copy of the client is passed through unchanged.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiError {
    /// The HTTP status, or the status the refusal would have had.
    pub status_code: u16,
    /// The stable error name.
    pub name: String,
    /// A sentence for a person.
    pub message: String,
    /// Who refused.
    pub source: ErrorSource,
    /// The numeric code some refusals carry.
    pub code: Option<i64>,
    /// Validation issues, when the error has them.
    pub errors: Option<Vec<ValidationIssue>>,
    /// Whether a taken resource can be claimed.
    pub claimable: Option<bool>,
    /// Structured details, when the error has a shape this client knows.
    pub details: Option<ErrorDetails>,
    /// `x-request-id`. Quote it when asking about a request.
    pub request_id: Option<String>,
    /// The rate-limit headers, when the answer came from the API.
    pub rate_limit: Option<RateLimit>,
}

impl ApiError {
    pub(crate) fn client(status_code: u16, name: &str, message: impl Into<String>) -> Self {
        ApiError {
            status_code,
            name: name.to_owned(),
            message: message.into(),
            source: ErrorSource::Client,
            code: None,
            errors: None,
            claimable: None,
            details: None,
            request_id: None,
            rate_limit: None,
        }
    }

    pub(crate) fn unknown(
        status_code: u16,
        message: String,
        request_id: Option<String>,
        rate_limit: Option<RateLimit>,
    ) -> Self {
        ApiError {
            status_code,
            name: UNKNOWN_ERROR_NAME.to_owned(),
            message,
            source: ErrorSource::Server,
            code: None,
            errors: None,
            claimable: None,
            details: None,
            request_id,
            rate_limit,
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "rasket: {} {}: {}",
            self.status_code, self.name, self.message
        )
    }
}

impl std::error::Error for ApiError {}

/// Why no answer arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionFailure {
    /// The request could not be sent or its answer could not be read.
    Network,
    /// No complete answer within the per-attempt timeout.
    Timeout,
}

/// A request that never got an answer. For a request that was safe to repeat the client has
/// already retried before returning it; for a send without an idempotency key it has not, and
/// whether the email was accepted is unknown.
#[derive(Debug)]
pub struct ConnectionError {
    /// Why.
    pub reason: ConnectionFailure,
    /// A sentence for a person.
    pub message: String,
    pub(crate) cause: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl fmt::Display for ConnectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "rasket: {}", self.message)
    }
}

impl std::error::Error for ConnectionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.cause
            .as_deref()
            .map(|cause| cause as &(dyn std::error::Error + 'static))
    }
}

/// Everything a call can fail with.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The API refused, answered with something that was not ours, or this client refused before
    /// sending (`source` says which). Boxed, so a `Result` stays small.
    Api(Box<ApiError>),
    /// No answer arrived.
    Connection(ConnectionError),
    /// A request body could not be written as JSON.
    Encode(String),
    /// The client was configured with something it cannot use (an empty key, a bad base URL).
    Config(String),
}

impl Error {
    /// The API error, when this is one.
    pub fn as_api(&self) -> Option<&ApiError> {
        match self {
            Error::Api(error) => Some(error),
            _ => None,
        }
    }

    /// The error name: the API's, or `unknown_error`, or `None` when no API error is involved.
    pub fn name(&self) -> Option<&str> {
        self.as_api().map(|error| error.name.as_str())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Api(error) => error.fmt(f),
            Error::Connection(error) => error.fmt(f),
            Error::Encode(message) => write!(f, "rasket: encoding the request body: {message}"),
            Error::Config(message) => write!(f, "rasket: {message}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Api(error) => Some(error.as_ref()),
            Error::Connection(error) => Some(error),
            _ => None,
        }
    }
}

impl From<ApiError> for Error {
    fn from(error: ApiError) -> Self {
        Error::Api(Box::new(error))
    }
}

impl From<ConnectionError> for Error {
    fn from(error: ConnectionError) -> Self {
        Error::Connection(error)
    }
}

fn parse_details(raw: &Value) -> Option<ErrorDetails> {
    let object = raw.as_object()?;
    if object.contains_key("recipient") && object.contains_key("region") {
        if let Ok(sandbox) = serde_json::from_value::<SandboxRefusal>(raw.clone()) {
            return Some(ErrorDetails::Sandbox(sandbox));
        }
    }
    if object.get("next").and_then(Value::as_str) == Some("checkout") {
        return Some(ErrorDetails::NextStep(NextStepRefusal {
            next: "checkout".to_owned(),
        }));
    }
    if object.contains_key("checks") {
        if let Ok(checks) = serde_json::from_value::<ChecksRefusal>(raw.clone()) {
            return Some(ErrorDetails::Checks(checks));
        }
    }
    None
}

fn parse_issues(raw: &Value) -> Option<Vec<ValidationIssue>> {
    let items = raw.as_array()?;
    Some(
        items
            .iter()
            .filter_map(|item| {
                Some(ValidationIssue {
                    path: item.get("path")?.as_str()?.to_owned(),
                    message: item.get("message")?.as_str()?.to_owned(),
                })
            })
            .collect(),
    )
}

/// An answer outside 2xx as an [`ApiError`], never a parse error.
pub(crate) fn error_from_response(
    status: u16,
    text: &[u8],
    request_id: Option<String>,
    rate_limit: Option<RateLimit>,
) -> ApiError {
    if let Ok(Value::Object(body)) = serde_json::from_slice::<Value>(text) {
        let status_code = body
            .get("statusCode")
            .and_then(Value::as_u64)
            .and_then(|code| u16::try_from(code).ok());
        let name = body.get("name").and_then(Value::as_str);
        let message = body.get("message").and_then(Value::as_str);
        if let (Some(status_code), Some(name), Some(message)) = (status_code, name, message) {
            let code = body.get("code").and_then(|code| {
                code.as_i64().or_else(|| {
                    code.as_f64()
                        .filter(|n| n.fract() == 0.0 && n.abs() < 9.0e15)
                        .map(|n| n as i64)
                })
            });
            return ApiError {
                status_code,
                name: name.to_owned(),
                message: message.to_owned(),
                source: ErrorSource::Server,
                code,
                errors: body.get("errors").and_then(parse_issues),
                claimable: body.get("claimable").and_then(Value::as_bool),
                details: body.get("details").and_then(parse_details),
                request_id,
                rate_limit,
            };
        }
    }
    ApiError::unknown(
        status,
        format!("The server answered {status} without a Rasket error body."),
        request_id,
        rate_limit,
    )
}
